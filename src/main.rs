use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

use riftdoor::account::{self, Change, SignIn, ask, change, keys, need_code, read_status, refusal};
use riftdoor::proto::{Code, MAX_PASSKEYS, Msg, hex};
use riftdoor::state;
use riftdoor::{Result, crypto, mail, node, server, tun};
use x25519_dalek::{PublicKey, StaticSecret};

const SUDO: &str = if cfg!(windows) { "" } else { "sudo " };
const HELP: &str = "\
riftdoor: a private network for all your devices

  riftdoor signup [EMAIL]       make an account and add this device
  riftdoor login [EMAIL]        add this device to your account
  riftdoor login --passkey      the same with a passkey, from any browser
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
  riftdoor remove NAME          remove a device, and change the network key it knows
  riftdoor logout               remove this one

  riftdoor password             change the password
  riftdoor 2fa on|off           ask for an authenticator code at login
  riftdoor passkey on           add a passkey to log in with
  riftdoor passkey off          remove all passkeys (`riftdoor passkey` counts them)
  riftdoor delete-account       delete the account and its devices

  riftdoor serve                run a server (settings: https://riftdoor.com/#server)

Questions and feedback: support@borodutch.com
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args == ["service"] {
        if let Err(e) = riftdoor::windows::serve() {
            eprintln!("riftdoor: {e}");
            std::process::exit(1);
        }
        return;
    }
    let many = args.first().is_some_and(|a| a == "serve");
    let mut rt = if many { tokio::runtime::Builder::new_multi_thread() } else { tokio::runtime::Builder::new_current_thread() };
    let rt = rt.enable_all().build().expect("the async runtime starts");
    if let Err(e) = rt.block_on(run(args)) {
        let hint = if e.to_string() == account::NOT_RUNNING { format!(": {SUDO}riftdoor install") } else { String::new() };
        eprintln!("riftdoor: {e}{hint}");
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
    let all = args.len();
    args.retain(|a| a != "--force");
    let force = args.len() < all;
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["login", "--passkey"] => {
            account::check(&dir, server.as_deref())?;
            let server = server.unwrap_or_else(|| account::CLOUD.into());
            let keys = page(&server, None)?;
            let name = account::sign_in_with_passkey(&dir, &server, &keys, &name.unwrap_or_else(hostname)).await?;
            signed_in(&dir, &name, false)
        }
        ["signup", ref rest @ ..] if rest.len() < 2 => sign_in(&dir, true, rest.first().copied(), server, name).await,
        ["login", ref rest @ ..] if rest.len() < 2 => sign_in(&dir, false, rest.first().copied(), server, name).await,
        ["up"] => {
            state::load(&dir)?;
            // A crash must not leave the keys in a file.
            #[cfg(unix)]
            unsafe {
                libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 })
            };
            node::run(dir, tun::Tun::create()?, stopped()).await
        }
        // Not in the help: the service runs it before the machine has a network.
        ["guard"] => {
            if state::load(&dir)?.exit.is_some() {
                tun::block()
            } else {
                Ok(())
            }
        }
        ["install"] => {
            state::load(&dir)?;
            service(true)?;
            println!("Riftdoor is running, and will start with this machine. See `riftdoor status`.");
            Ok(())
        }
        ["uninstall"] => {
            service(false)?;
            tun::leave_exit()
        }
        ["status"] => status(&dir),
        ["exit", "off"] => {
            account::use_exit(&dir, None)?;
            tun::leave_exit() // in case Riftdoor isn't running
        }
        ["exit", name] => {
            account::use_exit(&dir, Some(name))?;
            let mut why = String::new();
            for _ in 0..40 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let s = read_status(&dir)?;
                if s.devices.iter().any(|d| d.using_exit && Some(d.key) == state::load(&dir).ok().and_then(|s| s.exit)) {
                    println!("Internet traffic now goes through {name}, or nowhere until `riftdoor exit off`.");
                    return Ok(());
                }
                why = s.exit_problem;
            }
            Err(if why.is_empty() { "chosen, but Riftdoor isn't running: traffic goes out in the open until it is".into() } else { why.into() })
        }
        ["offer-exit", "on"] if cfg!(windows) => Err("Riftdoor can't be an exit on Windows yet, but it can on Linux and on a Mac".into()),
        ["offer-exit", on @ ("on" | "off")] => change(&dir, |s| s.offer_exit = on == "on"),
        ["name", name] => change(&dir, |s| s.name = name.into()),
        ["remove", name] => {
            state::load(&dir)?;
            let told = change_key(&dir, &password("Password: ")?, Change::Remove(name), force).await?;
            println!("Removed {name}. {told}");
            println!("If it was lost or stolen, or never yours, run `riftdoor password` on this device too.");
            Ok(())
        }
        ["logout"] => {
            if let Some(why) = account::log_out(&dir).await? {
                eprintln!("The server didn't confirm it ({why}). If another device still lists this one, remove it there.");
            }
            clean(&dir)
        }
        ["password"] => {
            state::load(&dir)?;
            let (old, new) = (password("Current password: ")?, new_password()?);
            let passkeys = match account::passkeys(&dir).await {
                Err(e) if e.to_string() == account::OLD_SERVER => 0,
                r => r?,
            };
            let told = change_key(&dir, &old, Change::Password(&new), force).await?;
            println!("Password changed. {told}");
            if passkeys > 0 {
                println!(
                    "Your passkeys ({passkeys}) went with the old password. Delete them where they are kept, and add new ones with `{SUDO}riftdoor passkey on`."
                );
            }
            Ok(())
        }
        ["passkey"] => {
            println!("Passkeys that log in to {}: {}", state::load(&dir)?.email, account::passkeys(&dir).await?);
            Ok(())
        }
        ["passkey", "on"] => {
            let s = state::load(&dir)?;
            // Before a passkey is made that couldn't be added.
            if account::passkeys(&dir).await? >= MAX_PASSKEYS {
                return Err(format!("{MAX_PASSKEYS} passkeys are as many as an account can have: `riftdoor passkey off` removes them all").into());
            }
            let (mut password_now, mut code) = (password("Password: ")?, None);
            let new = page(&s.server, Some(&s.email))?;
            // The passkey exists by now, so a mistyped password must not waste it.
            while let Err(e) = account::add_passkey(&dir, &password_now, code.take(), &new).await {
                match refusal(&*e) {
                    Code::NeedCode => code = Some(line("Two-factor code: ")?),
                    Code::Denied => {
                        eprintln!("{e}");
                        password_now = password("Password: ")?;
                    }
                    _ => return Err(e),
                }
            }
            println!("Passkey added. On your next device, run: {SUDO}riftdoor login --passkey");
            Ok(())
        }
        ["passkey", "off"] => {
            account::passkeys(&dir).await?; // or there is nothing to ask a password for
            let password = password("Password: ")?;
            if let Err(e) = account::remove_passkeys(&dir, &password, None).await {
                if !need_code(&*e) {
                    return Err(e);
                }
                account::remove_passkeys(&dir, &password, Some(line("Two-factor code: ")?)).await?;
            }
            println!(
                "No passkey logs in to this account now. Delete them where they are kept too. If one was stolen, change the password as well: only that ends it if the server is dishonest."
            );
            Ok(())
        }
        ["2fa", "on"] => {
            let s = state::load(&dir)?;
            let auth = keys(&s, &password("Password: ")?)?.auth.to_vec();
            let secret = crypto::random::<20>().to_vec();
            let key = crypto::base(crypto::BASE32, &secret);
            println!(
                "Add this key to your authenticator app:\n\n  {key}\n\nor open this on your phone:\n\n  otpauth://totp/Riftdoor:{}?secret={key}&issuer=Riftdoor\n",
                s.email
            );
            ask(&dir, &s, Msg::TwoFactor { auth, secret, code: line("The code it shows: ")? }).await?;
            println!("Two-factor login is on. Keep that key somewhere safe: without it or a signed-in device, nobody can let you back in.");
            Ok(())
        }
        ["2fa", "off"] => {
            let s = state::load(&dir)?;
            let auth = keys(&s, &password("Password: ")?)?.auth.to_vec();
            ask(&dir, &s, Msg::TwoFactor { auth, secret: vec![], code: line("Two-factor code: ")? }).await?;
            println!("Two-factor login is off.");
            Ok(())
        }
        ["delete-account"] => {
            let s = state::load(&dir)?;
            println!("This deletes {} on {} and disconnects all its devices.", s.email, s.server);
            let password = password("Password: ")?;
            if let Err(e) = account::delete(&dir, &password, None).await {
                if !need_code(&*e) {
                    return Err(e);
                }
                account::delete(&dir, &password, Some(line("Two-factor code: ")?)).await?;
            }
            clean(&dir)?;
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

/// Leaves nothing of the account on this device, nor of its traffic held back. Again, since the service writes its status
/// until it stops.
fn clean(dir: &Path) -> Result<()> {
    let _ = service(false);
    account::forget(dir)?;
    tun::leave_exit()
}

async fn stopped() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (mut term, mut int) = (signal(SignalKind::terminate()).expect("signals work"), signal(SignalKind::interrupt()).expect("signals work"));
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};
        let (mut c, mut close, mut b) = (ctrl_c().expect("signals work"), ctrl_close().expect("signals work"), ctrl_break().expect("signals work"));
        tokio::select! { _ = c.recv() => {}, _ = close.recv() => {}, _ = b.recv() => {} }
    }
}

async fn sign_in(dir: &Path, new: bool, email: Option<&str>, server: Option<String>, name: Option<String>) -> Result<()> {
    account::check(dir, server.as_deref())?;
    let email = match email {
        Some(e) => e.into(),
        None => line("Email: ")?,
    };
    let password = if new { new_password()? } else { password("Password: ")? };
    let mut how = SignIn { new, server, email, password, name: name.unwrap_or_else(hostname), code: None };
    let name = loop {
        let e = match account::sign_in(dir, &how).await {
            Ok(name) => break name,
            Err(e) => e,
        };
        let prompt = match refusal(&*e) {
            Code::NeedCode => "Two-factor code: ",
            Code::Confirm => {
                match how.code {
                    None => println!("We sent a code to {}, which shows that the address is yours.", crypto::normal_email(&how.email)),
                    Some(_) => eprintln!("{e}"),
                }
                "Code from the mail: "
            }
            _ => return Err(e),
        };
        how.code = Some(line(prompt)?);
    };
    signed_in(dir, &name, new)
}

fn signed_in(dir: &Path, name: &str, new: bool) -> Result<()> {
    println!("Signed in as \"{name}\" to network {}. Now run: {SUDO}riftdoor install", node::fingerprint(&state::load(dir)?.network));
    if !new {
        println!(
            "`riftdoor status` on your other devices must show the same network once they're connected. If one doesn't, don't trust the server."
        );
    }
    if new {
        println!("Nobody can reset your password, us included: it's what unlocks your network. Keep it in a password manager.");
    }
    Ok(())
}

/// Has a browser use a passkey (or make one for `email`) on the server's page, and takes the code it shows.
fn page(server: &str, email: Option<&str>) -> Result<crypto::PasswordKeys> {
    let key = StaticSecret::from(crypto::random::<32>());
    let email = email.map(|e| format!("/{}", escape(e))).unwrap_or_default();
    let scheme = if server.contains("://") { "" } else { "https://" };
    let link = format!("{scheme}{}/passkey#{}{email}", server.trim_end_matches('/'), hex::encode(PublicKey::from(&key).as_bytes()));
    eprintln!(
        "Open this link in a browser, here or on any device that has your passkeys:\n\n  {link}\n\nIf there is no such page, the server runs an older Riftdoor.\n"
    );
    if std::io::stdin().is_terminal() {
        browse(&link);
    }
    loop {
        if let Some(secret) = crypto::open_page_code(&key, &password("Paste the code it shows (it stays hidden here): ")?) {
            return Ok(crypto::passkey_keys(&secret));
        }
        eprintln!("That isn't the code from this link's page.");
    }
}

/// Opens a link as the person who ran sudo, if there is a screen to open it on. They can always do it by hand.
fn browse(link: &str) {
    use std::process::{Command, Stdio};
    let has = |name| std::env::var_os(name).is_some();
    if cfg!(windows) {
        return; // it would run as an administrator, as we do
    }
    if !cfg!(target_os = "macos") && !has("DISPLAY") && !has("WAYLAND_DISPLAY") {
        return;
    }
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut c = match std::env::var("SUDO_USER") {
        Ok(user) => {
            let mut c = Command::new("sudo");
            c.args(["-n", "-u", &user, opener]);
            c
        }
        Err(_) => Command::new(opener),
    };
    let _ = c.arg(link).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Percent-encoding, for an address in a link.
fn escape(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"@.-_".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(windows)]
fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

#[cfg(unix)]
fn hostname() -> String {
    let mut buf = [0u8; 256];
    unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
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
    account::check_new_password(&p)?;
    if std::io::stdin().is_terminal() && password("Again: ")? != p {
        return Err("those two weren't the same".into());
    }
    Ok(p)
}

/// `account::change_key`, and again with a two-factor code if the account has one.
async fn change_key(dir: &Path, password: &str, what: Change<'_>, force: bool) -> Result<String> {
    match account::change_key(dir, password, what, None, force).await {
        Err(e) if need_code(&*e) => account::change_key(dir, password, what, Some(line("Two-factor code: ")?), force).await,
        r => r,
    }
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
    println!("network {}", s.network);
    for id in s.strangers {
        println!(
            "WARNING: device {id} is signed in to your account but isn't part of this network, or has an address that was another device's. `riftdoor remove {id}`, and if it isn't yours, change your password. If it is, sign it in again."
        );
    }
    if !s.unprotected.is_empty() {
        println!("WARNING: some protection from other networks this device is on is missing: {}", s.unprotected);
    }
    if !s.exit_problem.is_empty() {
        println!("WARNING: {}", s.exit_problem);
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

#[cfg(unix)]
fn command(program: &str, args: &[&str]) -> Result<()> {
    let ok = std::process::Command::new(program).args(args).status().map_err(|e| format!("{program}: {e}"))?.success();
    if ok { Ok(()) } else { Err(format!("`{program} {}` failed", args.join(" ")).into()) }
}

#[cfg(windows)]
use riftdoor::windows::service;

/// The file the system will run as root: this one, or a copy if anyone but root could change it, as with Homebrew's.
#[cfg(unix)]
fn program() -> Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let exe = std::env::current_exe()?.canonicalize()?;
    if exe.ancestors().all(|p| p.metadata().is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)) {
        return Ok(exe);
    }
    let dir = state::dir();
    state::write(&dir, "riftdoor", &std::fs::read(&exe)?, 0o755)?;
    println!("Running a copy of {}, which others than root can change. After an update, run `sudo riftdoor install` again.", exe.display());
    Ok(dir.canonicalize()?.join("riftdoor"))
}

/// Has the system run `riftdoor up`: systemd on Linux, launchd on a Mac.
#[cfg(unix)]
fn service(on: bool) -> Result<()> {
    if std::env::current_exe()?.canonicalize()?.starts_with("/nix/store") {
        return Err(
            "Nix manages this copy. On NixOS, `services.riftdoor.enable = true` runs it; elsewhere, have your service manager run `riftdoor up`"
                .into(),
        );
    }
    let exe = if on { program()? } else { Default::default() };
    let exe = exe.to_str().filter(|e| !e.contains(['"', '\\', '%', '$', '<', '&'])).ok_or("riftdoor is in a folder with an unusual name")?;
    let root = |e: std::io::Error| format!("{e} (run this with sudo)");
    let remove = |path: &str| if Path::new(path).exists() { std::fs::remove_file(path).map_err(root) } else { Ok(()) };
    let copy = state::dir().join("riftdoor").to_string_lossy().into_owned(); // `program` made it, if anything did
    if cfg!(target_os = "macos") {
        let path = "/Library/LaunchDaemons/com.riftdoor.plist";
        if on {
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
        } else {
            remove(path)?;
        }
        let launchctl = |what| {
            let null = std::process::Stdio::null;
            let asked = std::process::Command::new("launchctl").args([what, "system/com.riftdoor"]).stdout(null()).stderr(null()).status();
            asked.is_ok_and(|s| s.success())
        };
        launchctl("bootout");
        // That comes back before Riftdoor has stopped and put everything back, and nothing can take its place until then.
        for _ in 0..100 {
            if !launchctl("print") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        return if on { command("launchctl", &["bootstrap", "system", path]) } else { Ok(remove(&copy)?) };
    }
    if !Path::new("/run/systemd/system").exists() {
        return if on { Err("this machine has no systemd: have its service manager run `riftdoor up`".into()) } else { Ok(()) };
    }
    let path = "/etc/systemd/system/riftdoor.service";
    let packaged = Path::new("/usr/lib/systemd/system/riftdoor.service").exists(); // from the .deb, .rpm or AUR package
    if !on {
        if packaged || Path::new(path).exists() {
            command("systemctl", &["disable", "--now", "riftdoor"])?;
            remove(path)?;
            command("systemctl", &["daemon-reload"])?;
        }
        return Ok(remove(&copy)?);
    }
    if packaged && exe == "/usr/bin/riftdoor" {
        remove(path)?; // of a copy installed before the package
    } else {
        std::fs::write(path, UNIT.replace("/usr/bin/riftdoor", &format!("\"{exe}\""))).map_err(root)?;
    }
    command("systemctl", &["daemon-reload"])?;
    command("systemctl", &["reenable", "riftdoor"])?;
    command("systemctl", &["restart", "riftdoor"])
}

/// The unit the packages bring, which runs /usr/bin/riftdoor.
#[cfg(unix)]
const UNIT: &str = include_str!("../packaging/riftdoor.service");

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
        mail: match var("RIFTDOOR_SMTP", "").as_str() {
            "" => None,
            url => Some(mail::Mail::parse(url, &var("RIFTDOOR_MAIL_FROM", ""))?),
        },
    };
    // A connection takes a file, and systems start programs with room for 1024 or fewer.
    #[cfg(unix)]
    unsafe {
        let mut files = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) == 0 {
            files.rlim_cur = files.rlim_max.min(20_000);
            libc::setrlimit(libc::RLIMIT_NOFILE, &files);
        }
    }
    let running = server::start(config).await?;
    println!("listening on http://{} and UDP {}", running.http, running.udp);
    tokio::select! { r = running.task => Ok(r?), _ = stopped() => Ok(()) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn addresses_in_links() {
        assert_eq!(super::escape("me+a/b#c@é.com"), "me%2Ba%2Fb%23c@%C3%A9.com");
    }
}
