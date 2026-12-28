//! What a person does with their account and this device, for the command line and the phone apps alike.

use std::path::Path;

use serde::Deserialize;

use crate::link::{connect, parse_server};
use crate::proto::{Code, Msg};
use crate::state::{self, State, Status};
use crate::{Result, crypto, node};

const CLOUD: &str = "https://cloud.riftdoor.com";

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
    let keys = crypto::password_keys(&email, &how.password);
    let mut link = connect(server, &mut Vec::new()).await?;
    link.send(if how.new {
        Msg::Signup { email: email.clone(), auth: keys.auth.into(), sealed: crypto::seal(&keys.wrap, b"network", &crypto::random::<32>()) }
    } else {
        Msg::Login { email: email.clone(), auth: keys.auth.into(), code }
    })
    .await?;
    let Msg::Session { token, id, sealed } = fine(link.next().await?)? else {
        return Err("the server gave an answer this version doesn't know".into());
    };
    let network = crypto::open(&keys.wrap, b"network", &sealed).ok_or("the server sent a network key your password doesn't open")?;
    let name = node::clean_name(&how.name);
    state::save(dir, &node::new_state(server.into(), email, id, token, network, name.clone()))?;
    Ok(name)
}

/// One request to the server as this device, beside the running one.
pub async fn ask(s: &State, m: Msg) -> Result<()> {
    let mut link = connect(&s.server, &mut Vec::new()).await?;
    link.send(Msg::Hello { token: s.token.clone(), watch: true }).await?;
    while !matches!(fine(link.next().await?)?, Msg::Ready { .. }) {}
    link.send(m).await?;
    fine(link.next().await?).map(drop)
}

/// Removes this device from the account, and the account from this device.
pub async fn log_out(dir: &Path) -> Result<()> {
    let s = state::load(dir)?;
    match ask(&s, Msg::Remove { id: s.id }).await {
        Err(e) if refusal(&*e) != Code::SignedOut => Err(e), // or another device has removed this one already
        _ => forget(dir),
    }
}

/// Deletes the account and everything in it.
pub async fn delete(dir: &Path, password: &str, code: Option<String>) -> Result<()> {
    let s = state::load(dir)?;
    let auth = crypto::password_keys(&s.email, password).auth.into();
    ask(&s, Msg::DeleteAccount { auth, code }).await?;
    forget(dir)
}

fn forget(dir: &Path) -> Result<()> {
    Ok(std::fs::remove_file(dir.join("state.json"))?)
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
    change(dir, |s| s.exit = Some(d.id))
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
