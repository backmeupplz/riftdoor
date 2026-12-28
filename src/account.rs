//! What a person does with their account and this device, for the command line and the phone apps alike.

use std::path::Path;

use serde::Deserialize;

use crate::crypto::{PasswordKeys, Vault};
use crate::link::{Link, connect, parse_server};
use crate::proto::{Code, Msg};
use crate::state::{self, State, Status};
use crate::{Result, crypto, node};

pub const CLOUD: &str = "https://cloud.riftdoor.com";

/// It has no word for what was asked.
pub const OLD_SERVER: &str = "the server runs an older Riftdoor, so update it first";

/// The server's no, and why.
#[derive(Debug)]
pub struct Refused {
    pub code: Code,
    pub text: String,
}

impl std::error::Error for Refused {}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

pub fn refusal(e: &(dyn std::error::Error + Send + Sync + 'static)) -> Code {
    e.downcast_ref::<Refused>().map_or(Code::Other, |r| r.code)
}

/// Whether the same again with a two-factor code will do.
pub fn need_code(e: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    refusal(e) == Code::NeedCode
}

fn fine(m: Msg) -> Result<Msg> {
    if let Msg::Error { code, text } = m { Err(Refused { code, text }.into()) } else { Ok(m) }
}

#[derive(Deserialize)]
pub struct SignIn {
    /// Make an account rather than add a device to one.
    #[serde(default)]
    pub new: bool,
    /// Riftdoor Cloud if there's none.
    pub server: Option<String>,
    pub email: String,
    pub password: String,
    /// What to call this device.
    pub name: String,
    /// For two factors, or from the mail that confirms a new account's address (`Code::Confirm`).
    pub code: Option<String>,
}

/// Whether signing in makes sense at all, before anyone types a password.
pub fn check(dir: &Path, server: Option<&str>) -> Result<()> {
    if let Ok(s) = state::load(dir) {
        return Err(format!("this device is already signed in as {}, so log out first", s.email).into());
    }
    let (tls, host, _) = parse_server(server.unwrap_or(CLOUD))?;
    let here = host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !tls && !here && std::env::var_os("RIFTDOOR_INSECURE").is_none() {
        return Err("the server's address must start with https://".into()); // RIFTDOOR_INSECURE=1 is for tests/e2e.sh
    }
    // Clears what the last account left there, and shows whether this user may write here at all.
    state::write(dir, "status.json", b"{}", 0o644)
}

pub fn check_new_password(p: &str) -> Result<()> {
    if p.chars().count() < 12 {
        return Err("use at least 12 characters: whoever runs the server could try to guess a short one".into());
    }
    Ok(())
}

/// Gives the name this device got.
pub async fn sign_in(dir: &Path, how: &SignIn) -> Result<String> {
    check(dir, how.server.as_deref())?;
    let server = how.server.as_deref().unwrap_or(CLOUD);
    if how.new {
        check_new_password(&how.password)?;
    }
    let (email, code) = (crypto::normal_email(&how.email), how.code.clone());
    let keys = crypto::password_keys(&parse_server(server)?.1, &email, &how.password);
    let (vault, mut servers) = (Vault::default(), Vec::new());
    let mut link = connect(server, &mut servers).await?;
    link.send(if how.new {
        Msg::Signup { email: email.clone(), auth: keys.auth.into(), sealed: vault.seal(&keys.wrap), code }
    } else {
        Msg::Login { email: email.clone(), auth: keys.auth.into(), code }
    })
    .await?;
    let Msg::Session { token, id, sealed, .. } = fine(link.next().await?)? else {
        return Err("the server gave an answer this version doesn't know".into());
    };
    // A new network has the key made here. The server could send back an older one that the same password opens.
    let vault = if how.new { Some(vault) } else { Vault::open(&keys.wrap, &sealed) };
    let vault = vault.ok_or("the server sent a network key your password doesn't open")?;
    join(dir, servers, node::new_state(server.into(), email, id, token, &vault, node::clean_name(&how.name)))
}

fn join(dir: &Path, servers: Vec<std::net::SocketAddr>, s: State) -> Result<String> {
    state::remember(dir, &state::Memory { servers, ..Default::default() })?;
    state::save(dir, &s)?;
    Ok(s.name)
}

/// The same with a passkey's keys, which stand in for the email address as well as the password.
pub async fn sign_in_with_passkey(dir: &Path, server: &str, keys: &PasswordKeys, name: &str) -> Result<String> {
    check(dir, Some(server))?;
    let mut servers = Vec::new();
    let mut link = connect(server, &mut servers).await?;
    link.send(Msg::LoginPasskey { passkey: keys.auth.into() }).await?;
    let Msg::Session { token, id, sealed, passkey } = fine(link.next().await?)? else {
        return Err("the server gave an answer this version doesn't know".into());
    };
    let open = || {
        let plain = crypto::open(&keys.wrap, b"passkey", &passkey)?;
        let (wrap, email) = plain.split_first_chunk()?;
        Some((Vault::open(wrap, &sealed)?, String::from_utf8(email.into()).ok()?))
    };
    let (vault, email) = open().ok_or("the server sent a network key your passkey doesn't open")?;
    join(dir, servers, node::new_state(server.into(), email, id, token, &vault, node::clean_name(name)))
}

/// Has a passkey stand in for the password from now on, until that changes.
pub async fn add_passkey(dir: &Path, password: &str, code: Option<String>, passkey: &PasswordKeys) -> Result<()> {
    let s = state::load(dir)?;
    let keys = keys(&s, password)?;
    // Not the network key, which would be an old one after the next removal, but what opens the vault that has it.
    let sealed = crypto::seal(&passkey.wrap, b"passkey", &[&keys.wrap[..], s.email.as_bytes()].concat());
    ask(dir, &s, Msg::Passkey { auth: keys.auth.into(), code, passkey: passkey.auth.into(), sealed }).await.map(drop)
}

pub async fn remove_passkeys(dir: &Path, password: &str, code: Option<String>) -> Result<()> {
    let s = state::load(dir)?;
    let auth = keys(&s, password)?.auth.into();
    ask(dir, &s, Msg::Passkey { auth, code, passkey: vec![], sealed: vec![] }).await.map(drop)
}

/// How many the account has.
pub async fn passkeys(dir: &Path) -> Result<u32> {
    match ask(dir, &state::load(dir)?, Msg::Passkeys { count: 0 }).await {
        Ok(Msg::Passkeys { count }) => Ok(count),
        Err(e) if e.to_string() == "unknown request" => Err(OLD_SERVER.into()),
        Err(e) => Err(e),
        Ok(_) => Err("the server gave an answer this version doesn't know".into()),
    }
}

/// A connection as this device, beside the running one, and what the server says first: every other device.
async fn hello(dir: &Path, s: &State) -> Result<(Link, Vec<Msg>)> {
    let mut link = connect(&s.server, &mut state::memory(dir).servers).await?;
    link.send(Msg::Hello { token: s.token.clone(), watch: true }).await?;
    let mut list = Vec::new();
    while !matches!(list.last(), Some(Msg::Ready { .. })) {
        list.push(fine(link.next().await?)?);
    }
    Ok((link, list))
}

/// One request to the server.
pub async fn ask(dir: &Path, s: &State, m: Msg) -> Result<Msg> {
    let (mut link, _) = hello(dir, s).await?;
    link.send(m).await?;
    fine(link.next().await?)
}

/// What the network key changes with.
#[derive(Clone, Copy)]
pub enum Change<'a> {
    /// The name, address or id of a device that leaves.
    Remove(&'a str),
    /// The account's next password.
    Password(&'a str),
}

/// Gives every device that stays a new network key, and tells who got it. `force` signs out those that can't prove who
/// they are; without it, they stop the change.
pub async fn change_key(dir: &Path, password: &str, what: Change<'_>, code: Option<String>, force: bool) -> Result<String> {
    let s = state::load(dir)?;
    let old = keys(&s, password)?;
    let (new, gone) = match what {
        Change::Remove(name) => (None, Some(name)),
        Change::Password(p) => (Some(keys(&s, p)?), None),
    };
    // An old vault would still open.
    if new.as_ref().is_some_and(|n| n.auth == old.auth) {
        return Err("that's the password you have now, so nothing was changed".into());
    }
    let (mut link, _) = hello(dir, &s).await?;
    link.send(Msg::Unlock { auth: old.auth.into(), code }).await?;
    let was = match fine(link.next().await?) {
        Ok(Msg::Vault { sealed }) => sealed,
        Ok(_) => return Err("the server gave an answer this version doesn't know".into()),
        Err(e) if e.to_string() == "unknown request" => return Err(OLD_SERVER.into()),
        Err(e) => return Err(e),
    };
    let vault = Vault::open(&old.wrap, &was).ok_or("the server sent a network key your password doesn't open")?;
    // After the vault: if the key changes in between, the server refuses, where an older list would fit nobody.
    let (_, list) = hello(dir, &s).await?;
    let mut s = state::load(dir)?; // it may have changed while the server was asked
    let change = node::change_network_key(&mut s, state::memory(dir).slot.unwrap_or_default(), &vault, &list, gone)?;
    if !change.lost.is_empty() && !force {
        return Err(format!(
            "these devices can't show that they are who the server says: {}.\n\
             That is normal for ones that signed in with Riftdoor 0.1, or if you just changed the password or removed a device elsewhere.\n\
             Add --force to go on. It signs them out, and `riftdoor logout` and `riftdoor login` bring them back.",
            change.lost.join(", ")
        )
        .into());
    }
    state::save(dir, &s)?; // its change key is new if it's from before 0.2
    let sealed = change.vault.seal(&new.as_ref().unwrap_or(&old).wrap);
    let rekey = Msg::Rekey { was, sealed, auth: new.as_ref().map_or(vec![], |n| n.auth.into()), devices: change.devices };
    let reply = async {
        link.send(rekey).await?;
        link.next().await
    };
    match reply.await {
        Ok(Msg::Ok) => {}
        Ok(Msg::Error { text, .. }) => return Err(text.into()),
        _ => {
            let next = match new {
                Some(_) => "Keep both passwords until you know which one works.",
                None => "Try again, and if that device is gone from the list, run `riftdoor password` to be sure.",
            };
            return Err(format!("the server didn't confirm the change, so it may or may not have been made. {next}").into());
        }
    }
    // Unless this device has heard of a later one by now.
    let save = || match change.vault.replaces(&state::load(dir)?.network) {
        true => state::write(dir, state::NEW_KEY, &change.own, 0o600),
        false => Ok(()),
    };
    save().map_err(|e| format!("the change was made, but this device couldn't save its new network key, and will ask the server for it: {e}"))?;
    let mut told = match &change.kept[..] {
        [] => "Your network has no other device.".into(),
        kept => format!("Your other devices, which now have a new network key: {}. Remove any that isn't yours.", kept.join(", ")),
    };
    if !change.lost.is_empty() {
        told += &format!(" Signed out: {}.", change.lost.join(", "));
    }
    Ok(told)
}

/// Removes this device from the account, and the account from this device. The keys go from here whatever the server says:
/// what it gives is why the server didn't confirm its part.
pub async fn log_out(dir: &Path) -> Result<Option<String>> {
    let s = state::load(dir)?;
    let asked = ask(dir, &s, Msg::Remove { id: s.id }).await;
    forget(dir)?;
    // Or another device has removed this one already.
    Ok(asked.err().filter(|e| refusal(&**e) != Code::SignedOut).map(|e| e.to_string()))
}

/// Deletes the account and everything in it.
pub async fn delete(dir: &Path, password: &str, code: Option<String>) -> Result<()> {
    let s = state::load(dir)?;
    let auth = keys(&s, password)?.auth.into();
    ask(dir, &s, Msg::DeleteAccount { auth, code }).await?;
    forget(dir)
}

/// The keys that a password makes for the server this device is on.
pub fn keys(s: &State, password: &str) -> Result<PasswordKeys> {
    Ok(crypto::password_keys(&parse_server(&s.server)?.1, &s.email, password))
}

/// Leaves nothing of the account in the folder.
pub fn forget(dir: &Path) -> Result<()> {
    for f in ["state.json", state::NEW_KEY, "memory.json", "status.json"] {
        match std::fs::remove_file(dir.join(f)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{f}: {e}").into()),
            _ => {}
        }
    }
    Ok(())
}

pub fn change(dir: &Path, f: impl FnOnce(&mut State)) -> Result<()> {
    let mut s = state::load(dir)?;
    f(&mut s);
    state::save(dir, &s) // the running device looks every second, or is told to on a phone
}

/// Has the running device use another as its exit, or none.
pub fn use_exit(dir: &Path, name: Option<&str>) -> Result<()> {
    let Some(name) = name else { return change(dir, |s| s.exit = None) };
    let d = find(dir, name)?;
    if !d.exit {
        return Err(format!("{} doesn't offer an exit: run `riftdoor offer-exit on` there first", d.name).into());
    }
    change(dir, |s| s.exit = Some(d.key))
}

pub const NOT_RUNNING: &str = "Riftdoor isn't running";

pub fn read_status(dir: &Path) -> Result<Status> {
    let text = std::fs::read(dir.join("status.json")).map_err(|_| NOT_RUNNING)?;
    Ok(serde_json::from_slice(&text).map_err(|_| NOT_RUNNING)?)
}

pub fn find(dir: &Path, name: &str) -> Result<state::Device> {
    let name = name.trim_end_matches(".rift").to_lowercase();
    let all = read_status(dir)?.devices;
    all.into_iter().find(|d| d.name == name || d.ip.to_string() == name).ok_or_else(|| format!("there's no other device called {name}").into())
}
