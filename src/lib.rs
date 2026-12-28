pub mod account;
pub mod crypto;
pub mod dns;
pub mod link;
pub mod mail;
pub mod node;
#[cfg(unix)]
pub mod phone;
pub mod proto;
pub mod server;
pub mod state;
pub mod tun;
#[cfg(windows)]
pub mod windows;

pub type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;
