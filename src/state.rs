//! What a device keeps on disk. Commands write it, the running device reads it, and there is no other way for the two
//! to talk: no socket, no local API.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::{crypto::NewKey, proto::hex};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub server: String,
    pub email: String,
    pub id: u64,
    #[serde(with = "hex")]
    pub token: Vec<u8>,
    /// The network key every device of the account shares, as of signing in. `load` gives the latest.
    #[serde(with = "hex")]
    pub network: Vec<u8>,
    /// This device's WireGuard private key.
    #[serde(with = "hex")]
    pub key: Vec<u8>,
    /// Opens new network keys (`crypto::Vault::change_key`). Empty from versions before 0.2.
    #[serde(with = "hex", default)]
    pub change_key: Vec<u8>,
    /// Proves this device's record (`crypto::Vault::member_key`). It changes with the network key.
    #[serde(with = "hex", default)]
    pub member: Vec<u8>,
    pub name: String,
    /// Offer this device as an exit.
    #[serde(default)]
    pub offer_exit: bool,
    /// The public key of the device to send internet traffic through. Not its id, which the server gives out.
    #[serde(default, deserialize_with = "any_exit")]
    pub exit: Option<crate::crypto::Key>,
}

/// An exit was chosen, even if this version can't tell which (0.1.0 wrote an id): one that isn't there blocks traffic, where
/// an error would let it out.
fn any_exit<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<crate::crypto::Key>, D::Error> {
    let exit = Option::<serde_json::Value>::deserialize(d)?;
    Ok(exit.map(|e| serde_json::from_value(e).unwrap_or_default()))
}

/// What the running device keeps for its next start, apart from `State` so that it never writes over a command's change.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    /// Its place in the network. Chosen here, not by the server.
    pub slot: Option<u16>,
    /// How often it had to move because the server said its address was taken.
    #[serde(default)]
    pub moves: u8,
    /// Whose key was first seen at each address. Nobody else gets that address from us, even when the first one is gone.
    #[serde(default)]
    pub owners: std::collections::BTreeMap<u16, String>,
    /// Where the server was found, the last one first: with an exit chosen, its name can't be looked up before the tunnel is there.
    pub servers: Vec<std::net::SocketAddr>,
}

pub fn remember(dir: &Path, m: &Memory) -> Result<()> {
    write(dir, "memory.json", &serde_json::to_vec(m)?, 0o600)
}

pub fn memory(dir: &Path) -> Memory {
    std::fs::read(dir.join("memory.json")).ok().and_then(|m| serde_json::from_slice(&m).ok()).unwrap_or_default()
}

/// What `riftdoor status` shows. Any user of the machine can read it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub connected: bool,
    /// The server no longer knows this device: it was removed, or the account was deleted.
    #[serde(default)]
    pub signed_out: bool,
    pub name: String,
    pub ip: Option<std::net::Ipv4Addr>,
    pub note: String,
    /// The same on every device that has the same network key.
    pub network: String,
    /// Why the chosen exit isn't carrying traffic; empty when it is, or when none is chosen.
    pub exit_problem: String,
    /// What keeps other networks from using our addresses, when it couldn't be set up; empty when it is.
    pub unprotected: String,
    /// Ids of devices signed in to the account that aren't part of this network.
    pub strangers: Vec<u64>,
    pub devices: Vec<Device>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: u64,
    pub key: crate::crypto::Key,
    pub name: String,
    pub ip: std::net::Ipv4Addr,
    pub online: bool,
    pub exit: bool,
    pub using_exit: bool,
    /// "direct" and how long a round trip takes, "relay", or nothing while idle.
    pub path: String,
    pub sent: u64,
    pub received: u64,
}

/// The latest network key, as the server sent it: sealed to this device. Not in `state.json`, where a command that saves
/// what it read a moment ago could bring the old one back.
pub const NEW_KEY: &str = "network.key";

/// How to run what changes the machine.
pub const AS_ROOT: &str = if cfg!(windows) { "run this in a terminal opened as administrator" } else { "run this as root, with sudo" };

/// On Windows it isn't in ProgramData, where any user could have made our folder before us and kept it.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RIFTDOOR_DIR") {
        return d.into();
    }
    if cfg!(windows) {
        return PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or("C:\\Program Files".into())).join("Riftdoor");
    }
    if cfg!(target_os = "macos") { "/var/db/riftdoor".into() } else { "/var/lib/riftdoor".into() }
}

pub fn load(dir: &Path) -> Result<State> {
    let path = dir.join("state.json");
    let text = std::fs::read(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "this device isn't signed in: run `riftdoor login` or `riftdoor signup`".to_string(),
        std::io::ErrorKind::PermissionDenied => AS_ROOT.to_string(),
        _ => format!("{}: {e}", path.display()),
    })?;
    let mut s: State = serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if s.network.len() != 32 || s.key.len() != 32 {
        return Err(format!("{}: bad key length", path.display()).into());
    }
    match std::fs::read(dir.join(NEW_KEY)) {
        // Checked before it was written. One that doesn't open is from before this device last signed in.
        Ok(sealed) => {
            if let Some(new) = NewKey::open(&s.change_key, &sealed) {
                (s.network, s.member) = (new.network.into(), new.member.into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", dir.join(NEW_KEY).display()).into()),
    }
    Ok(s)
}

pub fn save(dir: &Path, s: &State) -> Result<()> {
    write(dir, "state.json", &serde_json::to_vec_pretty(s)?, 0o600)
}

/// Replaces a file in one step, so a reader never sees half of it. The directory can be entered by anyone, for
/// `status.json`; the state in it is only the owner's.
pub fn write(dir: &Path, name: &str, body: &[u8], mode: u32) -> Result<()> {
    let mut d = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut d, 0o755);
    d.recursive(true).create(dir).map_err(|e| format!("{}: {e} ({AS_ROOT})", dir.display()))?;
    let tmp = dir.join(format!(".{name}.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    let f = std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode).open(&tmp);
    #[cfg(windows)]
    let f = if mode & 0o044 == 0 { crate::windows::create_private(&tmp) } else { o.open(&tmp) };
    let mut f = f.map_err(|e| format!("{}: {e} ({AS_ROOT})", tmp.display()))?;
    f.write_all(body)?;
    if name != "status.json" {
        f.sync_all()?; // the status is soon old anyway, and written while a phone is in someone's pocket
    }
    drop(f); // Windows won't rename a file that is open
    std::fs::rename(&tmp, dir.join(name))?;
    // A power cut mustn't bring an old key back.
    #[cfg(unix)]
    if name == NEW_KEY {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::State;

    #[test]
    fn an_exit_that_makes_no_sense_still_blocks() {
        let exit = |e: &str| {
            let s = format!(r#"{{"server":"","email":"","id":1,"token":"","network":"","key":"","name":"","exit":{e}}}"#);
            serde_json::from_str::<State>(&s).unwrap().exit
        };
        assert_eq!((exit("null"), exit("7")), (None, Some([0; 32])));
        assert_eq!(exit(&serde_json::to_string(&[5u8; 32]).unwrap()), Some([5; 32]));
    }
}
