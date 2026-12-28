//! What a device keeps on disk. Commands write it, the running device reads it, and there is no other way for the two
//! to talk: no socket, no local API.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::proto::hex;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub server: String,
    pub email: String,
    pub id: u64,
    #[serde(with = "hex")]
    pub token: Vec<u8>,
    /// The network key every device of the account shares.
    #[serde(with = "hex")]
    pub network: Vec<u8>,
    /// This device's WireGuard private key.
    #[serde(with = "hex")]
    pub key: Vec<u8>,
    pub name: String,
    /// Offer this device as an exit.
    #[serde(default)]
    pub offer_exit: bool,
    /// The id of the device to send internet traffic through.
    #[serde(default)]
    pub exit: Option<u64>,
}

/// What `riftdoor status` shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub connected: bool,
    pub name: String,
    pub ip: Option<std::net::Ipv4Addr>,
    pub note: String,
    pub devices: Vec<Device>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: u64,
    pub name: String,
    pub ip: std::net::Ipv4Addr,
    pub online: bool,
    pub exit: bool,
    pub using_exit: bool,
    /// "direct <address>", "relay" or nothing while idle.
    pub path: String,
    pub sent: u64,
    pub received: u64,
}

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RIFTDOOR_DIR") {
        return d.into();
    }
    if cfg!(windows) {
        return PathBuf::from(std::env::var_os("ProgramData").unwrap_or("C:\\ProgramData".into())).join("riftdoor");
    }
    if cfg!(target_os = "macos") { "/var/db/riftdoor".into() } else { "/var/lib/riftdoor".into() }
}

pub fn load(dir: &Path) -> Result<State> {
    let path = dir.join("state.json");
    let text = std::fs::read(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "this device isn't signed in: run `riftdoor login` or `riftdoor signup`".to_string(),
        std::io::ErrorKind::PermissionDenied => "run this as root (with sudo)".to_string(),
        _ => format!("{}: {e}", path.display()),
    })?;
    let s: State = serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if s.network.len() != 32 || s.key.len() != 32 {
        return Err(format!("{}: bad key length", path.display()).into());
    }
    Ok(s)
}

pub fn save(dir: &Path, s: &State) -> Result<()> {
    write(dir, "state.json", &serde_json::to_vec_pretty(s)?, 0o600)
}

/// Replaces a file in one step, so a reader never sees half of it. The directory can be entered by anyone, for
/// `status.json`; the state in it is only the owner's.
pub fn write(dir: &Path, name: &str, body: &[u8], mode: u32) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e} (run this as root)", dir.display()))?;
    let tmp = dir.join(format!(".{name}.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode);
    #[cfg(not(unix))]
    let _ = mode;
    let mut f = o.open(&tmp).map_err(|e| format!("{}: {e} (run this as root)", tmp.display()))?;
    f.write_all(body)?;
    if name != "status.json" {
        f.sync_all()?; // the status is soon old anyway, and written while a phone is in someone's pocket
    }
    Ok(std::fs::rename(&tmp, dir.join(name))?)
}
