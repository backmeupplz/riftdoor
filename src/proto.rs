//! What a device and a server say to each other over one connection. A frame is a big-endian u32 length, a kind byte
//! and a body: JSON for `Msg`, or a device id followed by bytes the server passes on without reading.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{Result, crypto};

pub const MAX_FRAME: usize = 64 * 1024;
/// From someone who hasn't signed in.
pub const MAX_STRANGER: usize = 8 * 1024;
/// A `Msg::Rekey`, which has a record and a key for each device: enough for as many as an account may have.
pub const MAX_REKEY: usize = 4 * 1024 * 1024;
/// In one account.
pub const MAX_PASSKEYS: u32 = 20;
/// The UDP question a device asks to learn its public address, and the answer.
pub const WHOAMI: u8 = 0xD0;
pub const YOUARE: u8 = 0xD1;
/// A sealed message between two devices, straight over UDP.
pub const PROBE: u8 = 0xD2;

#[derive(Clone, Debug, PartialEq)]
pub enum Frame {
    Msg(Msg),
    /// A WireGuard packet, relayed while there is no direct path.
    Packet(u64, Vec<u8>),
    /// A sealed `Signal`, which sets a direct path up.
    Signal(u64, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    // To the server
    Signup {
        email: String,
        #[serde(with = "hex")]
        auth: Vec<u8>,
        #[serde(with = "hex")]
        sealed: Vec<u8>,
        /// From the confirmation mail, on a server that sends one.
        code: Option<String>,
    },
    Login {
        email: String,
        #[serde(with = "hex")]
        auth: Vec<u8>,
        code: Option<String>,
    },
    /// The answer's `Session` also has the key that opens the vault, sealed to the passkey.
    LoginPasskey {
        #[serde(with = "hex")]
        passkey: Vec<u8>,
    },
    /// `watch`: a command, not the device itself, so nobody sees it come online.
    Hello {
        #[serde(with = "hex")]
        token: Vec<u8>,
        watch: bool,
    },
    /// This device's address slot and sealed `Record`.
    Put {
        slot: u16,
        #[serde(with = "hex")]
        record: Vec<u8>,
    },
    /// This device leaves. The others are removed by a `Rekey` without them.
    Remove {
        id: u64,
    },
    /// Shows the password, asks for the `Vault`, and allows a `Rekey` on this connection.
    Unlock {
        #[serde(with = "hex")]
        auth: Vec<u8>,
        code: Option<String>,
    },
    /// A new network key: `sealed` takes the vault's place if that is still `was`, and every device that isn't listed is
    /// out. With `auth`, the password changes too.
    Rekey {
        #[serde(with = "hex")]
        was: Vec<u8>,
        #[serde(with = "hex")]
        sealed: Vec<u8>,
        #[serde(with = "hex")]
        auth: Vec<u8>,
        devices: Vec<Kept>,
    },
    /// Turns two-factor sign-in on (`secret`, with a first `code` from it) or off (no `secret`).
    TwoFactor {
        #[serde(with = "hex")]
        auth: Vec<u8>,
        #[serde(with = "hex")]
        secret: Vec<u8>,
        code: String,
    },
    /// Adds a passkey (what it proves itself with, and the vault's key and the email address sealed to it), or removes them
    /// all (no `passkey`).
    Passkey {
        #[serde(with = "hex")]
        auth: Vec<u8>,
        code: Option<String>,
        #[serde(with = "hex")]
        passkey: Vec<u8>,
        #[serde(with = "hex")]
        sealed: Vec<u8>,
    },
    /// How many passkeys the account has: the question, whatever its count, and the answer.
    Passkeys {
        count: u32,
    },
    DeleteAccount {
        #[serde(with = "hex")]
        auth: Vec<u8>,
        code: Option<String>,
    },
    // From the server
    Session {
        #[serde(with = "hex")]
        token: Vec<u8>,
        id: u64,
        #[serde(with = "hex")]
        sealed: Vec<u8>,
        /// What `Msg::Passkey` left, for whoever signs in with one.
        #[serde(with = "hex", default)]
        passkey: Vec<u8>,
    },
    Vault {
        #[serde(with = "hex")]
        sealed: Vec<u8>,
    },
    /// The latest network key, sealed to this device. Comes before the others' records, which are sealed with it.
    NewKey {
        #[serde(with = "hex")]
        sealed: Vec<u8>,
    },
    Peer {
        id: u64,
        slot: u16,
        #[serde(with = "hex")]
        record: Vec<u8>,
        online: bool,
    },
    Gone {
        id: u64,
    },
    /// Every device has been sent.
    Ready {
        udp: u16,
    },
    Ok,
    Error {
        code: Code,
        #[serde(deserialize_with = "plain_text")]
        text: String,
    },
    /// Something a newer version says.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// Wrong email, password or two-factor code.
    Denied,
    NeedCode,
    /// Signing up takes the code from the confirmation mail, and this one had none or a wrong one.
    Confirm,
    /// The token is unknown: the device was removed.
    SignedOut,
    SlotTaken,
    #[serde(other)]
    Other,
}

/// Text from a server, made safe to print: it can't move the cursor, change colors or go on forever.
pub fn plain(text: &str) -> String {
    text.chars().filter(|c| matches!(c, ' '..='~')).take(200).collect()
}

fn plain_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(plain(&String::deserialize(d)?))
}

/// A device that stays when the network key changes: its record under the new key, and that key sealed to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub id: u64,
    #[serde(with = "hex")]
    pub record: Vec<u8>,
    #[serde(with = "hex")]
    pub key: Vec<u8>,
}

/// What the devices of a network know about each other. Sealed with the network key, so the server can't read or
/// change it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    #[serde(with = "hex")]
    pub key: Vec<u8>,
    /// Lets the others send their internet traffic out through it.
    pub exit: bool,
    /// That the device itself says all this, to whoever has the password (`Record::proof`). Empty from versions before 0.2.
    #[serde(with = "hex", default)]
    pub proof: Vec<u8>,
}

impl Record {
    /// With the device's `crypto::Vault::member_key`. The network key alone doesn't show who wrote a record: any device
    /// has that, and a removed one had it.
    pub fn proof(&self, member: &[u8], id: u64, slot: u16) -> Vec<u8> {
        crypto::derive(member, &record_aad(id, slot), &[b"riftdoor record", &[self.exit.into()], &self.key, self.name.as_bytes()]).into()
    }
}

pub fn record_aad(id: u64, slot: u16) -> Vec<u8> {
    [&b"record"[..], &id.to_be_bytes(), &slot.to_be_bytes()].concat()
}

/// From one device to another through the server, sealed with the pair's key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Signal {
    /// The device with the lower id makes the offers; the other asks for one.
    Want,
    Offer {
        #[serde(with = "hex")]
        key: Vec<u8>,
    },
    Answer {
        #[serde(with = "hex")]
        ct: Vec<u8>,
    },
    /// Where this device may be reached directly.
    Addrs { addrs: Vec<std::net::SocketAddr> },
}

pub fn signal_aad(from: u64, to: u64) -> Vec<u8> {
    [&b"signal"[..], &from.to_be_bytes(), &to.to_be_bytes()].concat()
}

pub fn probe_aad(from: u64, to: u64) -> Vec<u8> {
    [&b"probe"[..], &from.to_be_bytes(), &to.to_be_bytes()].concat()
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0; 4];
        match self {
            Frame::Msg(m) => {
                out.push(0);
                serde_json::to_writer(&mut out, m).expect("messages serialize");
            }
            Frame::Packet(id, body) | Frame::Signal(id, body) => {
                out.push(if matches!(self, Frame::Packet(..)) { 1 } else { 2 });
                out.extend(id.to_be_bytes());
                out.extend(body);
            }
        }
        let len = (out.len() - 4) as u32;
        out[..4].copy_from_slice(&len.to_be_bytes());
        out
    }

    fn decode(kind: u8, body: &[u8]) -> Result<Frame> {
        let addressed = || -> Result<(u64, Vec<u8>)> {
            let (id, body) = body.split_first_chunk().ok_or("short frame")?;
            Ok((u64::from_be_bytes(*id), body.to_vec()))
        };
        Ok(match kind {
            0 => Frame::Msg(serde_json::from_slice(body)?),
            1 => addressed().map(|(id, b)| Frame::Packet(id, b))?,
            2 => addressed().map(|(id, b)| Frame::Signal(id, b))?,
            _ => return Err("unknown frame".into()),
        })
    }
}

/// Reads one frame. Not cancel-safe: give it a task of its own.
pub async fn read(r: &mut (impl AsyncRead + Unpin)) -> Result<Frame> {
    let len = r.read_u32().await? as usize;
    body(r, len, MAX_FRAME).await
}

/// The rest of a frame, after its length.
pub async fn body(r: &mut (impl AsyncRead + Unpin), len: usize, max: usize) -> Result<Frame> {
    if len == 0 || len > max {
        return Err("bad frame length".into());
    }
    // Grows as it arrives, so claiming a large frame costs us nothing.
    let mut buf = Vec::new();
    if r.take(len as u64).read_to_end(&mut buf).await? < len {
        return Err("the connection ended inside a frame".into());
    }
    Frame::decode(buf[0], &buf[1..])
}

pub async fn write(w: &mut (impl AsyncWrite + Unpin), f: &Frame) -> Result<()> {
    w.write_all(&f.encode()).await?;
    Ok(w.flush().await?)
}

/// The head of an HTTP request or response, up to its blank line. Byte by byte, since what follows isn't HTTP;
/// callers buffer the stream.
pub async fn read_head(r: &mut (impl AsyncRead + Unpin)) -> Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 {
            return Err("oversized HTTP head".into());
        }
        head.push(r.read_u8().await?);
    }
    Ok(String::from_utf8(head)?)
}

/// The last value of a header, trimmed.
pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).filter_map(|l| l.split_once(':')).filter(|(k, _)| k.eq_ignore_ascii_case(name)).last().map(|(_, v)| v.trim())
}

pub mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn encode(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn decode(s: &str) -> Option<Vec<u8>> {
        if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
    }

    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(b))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        decode(&String::deserialize(d)?).ok_or_else(|| D::Error::custom("not hex"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_round_trip() {
        let frames = [
            Frame::Msg(Msg::Peer { id: u64::MAX, slot: 7, record: vec![0, 255], online: true }),
            Frame::Packet(9, vec![1, 2, 3]),
            Frame::Signal(1, vec![]),
        ];
        for f in frames {
            assert_eq!(read(&mut &f.encode()[..]).await.unwrap(), f);
        }
        assert!(read(&mut &[0, 0, 0, 2, 1, 9][..]).await.is_err(), "too short for an id");
        assert!(read(&mut &[255, 255, 255, 255, 0][..]).await.is_err(), "too long");
    }

    #[test]
    fn server_text_is_only_text() {
        let m = r#"{"t":"error","code":"other","text":"\u001b[2J\u009b1mhi\r\u202e there"}"#;
        assert_eq!(serde_json::from_str::<Msg>(m).unwrap(), Msg::Error { code: Code::Other, text: "[2J1mhi there".into() });
    }

    #[test]
    fn hex_refuses_what_isnt() {
        assert_eq!(hex::decode("00ff"), Some(vec![0, 255]));
        assert!(hex::decode("0").is_none() && hex::decode("zz").is_none() && hex::decode("é").is_none());
    }
}
