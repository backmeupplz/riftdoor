use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

use riftdoor::link::{connect, parse_server};
use riftdoor::proto::{Code, Msg};
use riftdoor::state::{self, State, Status};
use riftdoor::{Result, crypto, node, server, tun};

const CLOUD: &str = "https://cloud.riftdoor.com";
const HELP: &str = "\
riftdoor: a private network for all your devices

  riftdoor signup [EMAIL]       make an account and add this device
  riftdoor login [EMAIL]        add this device to your account
      --server URL              your own server instead of cloud.riftdoor.com
      --name NAME               what to call this device
  riftdoor install              run in the background, now and at every start
  riftdoor uninstall            stop that
  riftdoor up                   run in this terminal instead

  riftdoor status               this device and the others
  riftdoor exit NAME            send all internet traffic through that device
  riftdoor exit off
  riftdoor offer-exit on|off    let the others do that through this device
  riftdoor name NAME            rename this device
  riftdoor remove NAME          remove a device from the account
  riftdoor logout               remove this one

  riftdoor password             change the password
  riftdoor 2fa on|off           ask for an authenticator code at login
  riftdoor delete-account       delete the account and its devices

  riftdoor serve                run a server (settings: https://riftdoor.com/#server)

Questions and feedback: support@borodutch.com
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let many = args.first().is_some_and(|a| a == "serve");
    let mut rt = if many { tokio::runtime::Builder::new_multi_thread() } else { tokio::runtime::Builder::new_current_thread() };
    let rt = rt.enable_all().build().expect("the async runtime starts");
    if let Err(e) = rt.block_on(run(args)) {
        eprintln!("riftdoor: {e}");
        std::process::exit(1);
    }
}

/// Takes `--flag VALUE` out of the arguments.
fn flag(args: &mut Vec<String>, name: &str) -> Result<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value").into());
    }
    args.remove(i);
    Ok(Some(args.remove(i)))
}

async fn run(mut args: Vec<String>) -> Result<()> {
    let dir = state::dir();
    let (server, name) = (flag(&mut args, "--server")?, flag(&mut args, "--name")?);
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["signup", ref rest @ ..] if rest.len() < 2 => sign_in(&dir, true, rest.first().copied(), server, name).await,
        ["login", ref rest @ ..] if rest.len() < 2 => sign_in(&dir, false, rest.first().copied(), server, name).await,
        ["up"] => {
            state::load(&dir)?;
            node::run(dir, tun::Tun::create()?, stopped()).await
        }
        ["install"] => {
            state::load(&dir)?;
            service(true)?;
            println!("Riftdoor is running, and will start with this machine. See `riftdoor status`.");
            Ok(())
        }
        ["uninstall"] => service(false),
        ["status"] => status(&dir),
        ["exit", "off"] => change(&dir, |s| s.exit = None),
        ["exit", name] => {
            let d = find(&dir, name)?;
            if !d.exit {
                return Err(format!("{} doesn't offer an exit: run `riftdoor offer-exit on` there first", d.name).into());
            }
            change(&dir, |s| s.exit = Some(d.id))
        }
        ["offer-exit", on @ ("on" | "off")] => change(&dir, |s| s.offer_exit = on == "on"),
        ["name", name] => change(&dir, |s| s.name = name.into()),
        ["remove", name] => {
            let (s, d) = (state::load(&dir)?, find(&dir, name)?);
            ask(&s, Msg::Remove { id: d.id }).await?;
            println!("Removed {}. If it was lost or stolen, change your password too.", d.name);
            Ok(())
        }
        ["logout"] => {
            let s = state::load(&dir)?;
            // Signed out already, when another device removed this one.
            if let Err(e) = ask(&s, Msg::Remove { id: s.id }).await
                && !e.to_string().contains("removed")
            {
                return Err(e);
            }
            let _ = service(false);
            Ok(std::fs::remove_file(dir.join("state.json"))?)
        }
        ["password"] => {
            let s = state::load(&dir)?;
            let old = password("Current password: ")?;
            let new = new_password()?;
            let (old, new) = (crypto::password_keys(&s.email, &old), crypto::password_keys(&s.email, &new));
            let sealed = crypto::seal(&new.wrap, b"network", &s.network);
            with_code(&s, |code| Msg::Password { auth: old.auth.into(), code, new_auth: new.auth.into(), sealed: sealed.clone() }).await?;
            println!("Password changed. Your devices stay signed in.");
            Ok(())
        }
        ["2fa", "on"] => {
            let s = state::load(&dir)?;
            let auth = crypto::password_keys(&s.email, &password("Password: ")?).auth.to_vec();
            let secret = crypto::random::<20>().to_vec();
            let key = base32(&secret);
            println!(
                "Add this key to your authenticator app:\n\n  {key}\n\nor open this on your phone:\n\n  otpauth://totp/Riftdoor:{}?secret={key}&issuer=Riftdoor\n",
                s.email
            );
            ask(&s, Msg::TwoFactor { auth, secret, code: line("The code it shows: ")? }).await?;
            println!("Two-factor login is on. Keep that key somewhere safe: without it or a signed-in device, nobody can let you back in.");
            Ok(())
        }
        ["2fa", "off"] => {
            let s = state::load(&dir)?;
            let auth = crypto::password_keys(&s.email, &password("Password: ")?).auth.to_vec();
            ask(&s, Msg::TwoFactor { auth, secret: vec![], code: line("Two-factor code: ")? }).await?;
            println!("Two-factor login is off.");
            Ok(())
        }
        ["delete-account"] => {
            let s = state::load(&dir)?;
            println!("This deletes {} on {} and disconnects all its devices.", s.email, s.server);
            let auth = crypto::password_keys(&s.email, &password("Password: ")?).auth;
            with_code(&s, |code| Msg::DeleteAccount { auth: auth.into(), code }).await?;
            let _ = service(false);
            std::fs::remove_file(dir.join("state.json"))?;
            println!("Deleted.");
            Ok(())
        }
        ["serve"] => serve().await,
        ["--version" | "-V" | "version"] => {
            println!("riftdoor {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [] | ["help" | "--help" | "-h"] => {
            print!("{HELP}");
            Ok(())
        }
        _ => Err(format!("I don't know `riftdoor {}`. See `riftdoor help`.", words.join(" ")).into()),
    }
}

async fn stopped() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (mut term, mut int) = (signal(SignalKind::terminate()).expect("signals work"), signal(SignalKind::interrupt()).expect("signals work"));
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

async fn sign_in(dir: &Path, new: bool, email: Option<&str>, server: Option<String>, name: Option<String>) -> Result<()> {
    if let Ok(s) = state::load(dir) {
        return Err(format!("this device is already signed in as {}: run `riftdoor logout` first", s.email).into());
    }
    let server = server.unwrap_or_else(|| CLOUD.into());
    let (tls, ..) = parse_server(&server)?;
    if !tls && std::env::var_os("RIFTDOOR_INSECURE").is_none() {
        return Err("the server's address must start with https:// (RIFTDOOR_INSECURE=1 allows http:// for testing)".into());
    }
    let email = crypto::normal_email(&match email {
        Some(e) => e.into(),
        None => line("Email: ")?,
    });
    let password = if new { new_password()? } else { password("Password: ")? };
    // Before asking for a server's word: a folder we can't write means the wrong user.
    state::write(dir, "status.json", b"{}", 0o644)?;
    let keys = crypto::password_keys(&email, &password);
    let mut link = connect(&server, &mut Vec::new()).await?;
    let first = if new {
        Msg::Signup { email: email.clone(), auth: keys.auth.into(), sealed: crypto::seal(&keys.wrap, b"network", &crypto::random::<32>()) }
    } else {
        Msg::Login { email: email.clone(), auth: keys.auth.into(), code: None }
    };
    link.send(first).await?;
    let mut reply = link.next().await?;
    if let Msg::Error { code: Code::NeedCode, .. } = reply {
        link.send(Msg::Login { email: email.clone(), auth: keys.auth.into(), code: Some(line("Two-factor code: ")?) }).await?;
        reply = link.next().await?;
    }
    let (token, id, sealed) = match reply {
        Msg::Session { token, id, sealed } => (token, id, sealed),
        Msg::Error { text, .. } => return Err(text.into()),
        _ => return Err("the server gave an answer this version doesn't know".into()),
    };
    let network = crypto::open(&keys.wrap, b"network", &sealed).ok_or("the server sent a network key your password doesn't open")?;
    let name = node::clean_name(&name.unwrap_or_else(hostname));
    state::save(dir, &node::new_state(server, email, id, token, network, name.clone()))?;
    println!("Signed in as \"{name}\". Now run: sudo riftdoor install");
    if new {
        println!("Nobody can reset your password, us included: it's what unlocks your network. Keep it in a password manager.");
    }
    Ok(())
}

fn hostname() -> String {
    let mut buf = [0u8; 256];
    #[cfg(unix)]
    unsafe {
        libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1)
    };
    let end = buf.iter().position(|&b| b == 0).unwrap_or(0);
    String::from_utf8_lossy(&buf[..end]).into()
}

fn line(prompt: &str) -> Result<String> {
    if std::io::stdin().is_terminal() {
        eprint!("{prompt}");
        std::io::stderr().flush()?;
    }
    let mut s = String::new();
    if std::io::stdin().lock().read_line(&mut s)? == 0 {
        return Err("nothing to read an answer from".into());
    }
    Ok(s.trim().into())
}

fn password(prompt: &str) -> Result<String> {
    // Without a terminal (a setup script), one line of standard input per password.
    if std::io::stdin().is_terminal() { Ok(rpassword::prompt_password(prompt)?) } else { line(prompt) }
}

fn new_password() -> Result<String> {
    let p = password("New password: ")?;
    if p.chars().count() < 12 {
        return Err("use at least 12 characters: whoever runs the server could try to guess a short one".into());
    }
    if std::io::stdin().is_terminal() && password("Again: ")? != p {
        return Err("those two weren't the same".into());
    }
    Ok(p)
}

/// One request to the server as this device, beside the running one.
async fn ask(s: &State, m: Msg) -> Result<()> {
    let mut link = connect(&s.server, &mut Vec::new()).await?;
    link.send(Msg::Hello { token: s.token.clone(), watch: true }).await?;
    loop {
        match link.next().await? {
            Msg::Ready { .. } => break,
            Msg::Error { text, .. } => return Err(text.into()),
            _ => {}
        }
    }
    link.send(m).await?;
    match link.next().await? {
        Msg::Error { code: Code::NeedCode, .. } => Err(NEED_CODE.into()),
        Msg::Error { text, .. } => Err(text.into()),
        _ => Ok(()),
    }
}

const NEED_CODE: &str = "this account needs its two-factor code";

/// `ask`, and again with a two-factor code if the account has one.
async fn with_code(s: &State, m: impl Fn(Option<String>) -> Msg) -> Result<()> {
    match ask(s, m(None)).await {
        Err(e) if e.to_string() == NEED_CODE => ask(s, m(Some(line("Two-factor code: ")?))).await,
        r => r,
    }
}

fn change(dir: &Path, f: impl FnOnce(&mut State)) -> Result<()> {
    let mut s = state::load(dir)?;
    f(&mut s);
    state::save(dir, &s) // the running device looks every second
}

fn read_status(dir: &Path) -> Result<Status> {
    let text = std::fs::read(dir.join("status.json")).map_err(|_| "riftdoor isn't running: sudo riftdoor install")?;
    Ok(serde_json::from_slice(&text).map_err(|_| "riftdoor isn't running: sudo riftdoor install")?)
}

fn find(dir: &Path, name: &str) -> Result<state::Device> {
    let name = name.trim_end_matches(".rift").to_lowercase();
    let all = read_status(dir)?.devices;
    all.into_iter()
        .find(|d| d.name == name || d.ip.to_string() == name)
        .ok_or_else(|| format!("there's no other device called {name}: see `riftdoor status`").into())
}

fn status(dir: &Path) -> Result<()> {
    let s = read_status(dir)?;
    let ip = s.ip.map_or("-".into(), |i| i.to_string());
    println!(
        "{:<24} {ip:<15} {}{}",
        s.name,
        if s.connected { "this device" } else { "not connected" },
        if s.note.is_empty() { String::new() } else { format!(": {}", s.note) }
    );
    for d in s.devices {
        let mut about = vec![if d.online { "online" } else { "offline" }.to_string()];
        about.extend((!d.path.is_empty()).then_some(d.path));
        about.extend(d.exit.then(|| if d.using_exit { "exit, in use" } else { "offers an exit" }.to_string()));
        if d.sent + d.received > 0 {
            about.push(format!("{} sent, {} received", size(d.sent), size(d.received)));
        }
        println!("{:<24} {:<15} {}", d.name, d.ip, about.join(", "));
    }
    Ok(())
}

fn size(n: u64) -> String {
    match n {
        0..1_000_000 => format!("{:.1} kB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.1} GB", n as f64 / 1e9),
    }
}

fn base32(b: &[u8]) -> String {
    let bits: String = b.iter().map(|b| format!("{b:08b}")).collect();
    let digit = |c: &[u8; 5]| b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[c.iter().fold(0, |n, b| n * 2 + (b - b'0') as usize)] as char;
    bits.as_bytes().as_chunks().0.iter().map(digit).collect() // 20 bytes are exactly 32 digits
}

fn command(program: &str, args: &[&str]) -> Result<()> {
    let ok = std::process::Command::new(program).args(args).status().map_err(|e| format!("{program}: {e}"))?.success();
    if ok { Ok(()) } else { Err(format!("`{program} {}` failed", args.join(" ")).into()) }
}

/// Has the system run `riftdoor up`: systemd on Linux, launchd on a Mac.
fn service(on: bool) -> Result<()> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let exe = exe.to_str().ok_or("riftdoor is in a folder with an unusual name")?;
    let root = |e: std::io::Error| format!("{e} (run this with sudo)");
    if cfg!(target_os = "macos") {
        let path = "/Library/LaunchDaemons/com.riftdoor.plist";
        let _ = std::process::Command::new("launchctl").args(["bootout", "system/com.riftdoor"]).stderr(std::process::Stdio::null()).status();
        if !on {
            return if Path::new(path).exists() { Ok(std::fs::remove_file(path).map_err(root)?) } else { Ok(()) };
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>com.riftdoor</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>up</string></array>
<key>RunAtLoad</key><true/><key>KeepAlive</key><true/>
<key>StandardErrorPath</key><string>/var/log/riftdoor.log</string>
</dict></plist>
"#
        );
        std::fs::write(path, plist).map_err(root)?;
        return command("launchctl", &["bootstrap", "system", path]);
    }
    if !Path::new("/run/systemd/system").exists() {
        return if on { Err("this machine has no systemd: have its service manager run `riftdoor up`".into()) } else { Ok(()) };
    }
    let path = "/etc/systemd/system/riftdoor.service";
    if !on {
        if Path::new(path).exists() {
            command("systemctl", &["disable", "--now", "riftdoor"])?;
            std::fs::remove_file(path).map_err(root)?;
            command("systemctl", &["daemon-reload"])?;
        }
        return Ok(());
    }
    let unit = format!(
        "[Unit]\nDescription=Riftdoor private network\nAfter=network-online.target\nWants=network-online.target\n\n\
         [Service]\nExecStart=\"{exe}\" up\nRestart=always\nRestartSec=5\n\n[Install]\nWantedBy=multi-user.target\n"
    );
    std::fs::write(path, unit).map_err(root)?;
    command("systemctl", &["daemon-reload"])?;
    command("systemctl", &["enable", "riftdoor"])?;
    command("systemctl", &["restart", "riftdoor"])
}

async fn serve() -> Result<()> {
    let var = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let addr = |name: &str, default: &str| -> Result<std::net::SocketAddr> {
        let v = var(name, default);
        Ok(v.parse().map_err(|_| format!("{name}: {v} isn't an address such as {default}"))?)
    };
    let config = server::Config {
        db: var("RIFTDOOR_DB", "riftdoor.db"),
        http: addr("RIFTDOOR_ADDR", "0.0.0.0:8080")?,
        udp: addr("RIFTDOOR_UDP", "0.0.0.0:7433")?,
        public_udp: std::env::var("RIFTDOOR_PUBLIC_UDP").ok().map(|p| p.parse()).transpose()?,
        open_signup: var("RIFTDOOR_SIGNUP", "") == "open",
        trust_proxy: var("RIFTDOOR_TRUST_PROXY", "") == "1",
    };
    let running = server::start(config).await?;
    println!("listening on http://{} and UDP {}", running.http, running.udp);
    tokio::select! { r = running.task => Ok(r?), _ = stopped() => Ok(()) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base32_as_authenticators_read_it() {
        assert_eq!(super::base32(b"12345678901234567890"), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    }
}
