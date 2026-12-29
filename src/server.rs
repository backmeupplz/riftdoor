//! The server: accounts, which devices are online, and passing sealed bytes between them. It never holds a key that
//! opens anything. One HTTP port (put it behind an HTTPS proxy) and one UDP port that tells devices their public address.
//!
//! Anyone may be on the other end, so everything one of them can make it hold or do has a limit. Locks are taken in the
//! order `online`, `db`, `limits`, and `online`, which every relayed packet needs, is never held while SQLite works.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, ToSql, params};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::timeout;

use crate::Result;
use crate::crypto::{self, Key, derive, mail_code, normal_email, random, sha256, totp_step};
use crate::mail::{self, Mail};
use crate::proto::{self, Code, Frame, Msg};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA secure_delete = ON;
CREATE TABLE IF NOT EXISTS accounts (
  id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, salt BLOB NOT NULL, auth BLOB NOT NULL, sealed BLOB NOT NULL,
  totp BLOB, totp_step INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS devices (
  id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE, token BLOB NOT NULL UNIQUE,
  slot INTEGER, record BLOB, created INTEGER NOT NULL DEFAULT 0, new_key BLOB, UNIQUE (account, slot)
) STRICT;
CREATE TABLE IF NOT EXISTS claimed (yes INTEGER PRIMARY KEY) STRICT;
CREATE TABLE IF NOT EXISTS passkeys (
  id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE, auth BLOB NOT NULL UNIQUE,
  sealed BLOB NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS passkeys_account ON passkeys (account);
-- They have the old password's key to the vault, and whoever knew that password may have added one. A trigger, so that it
-- happens under a version that doesn't know passkeys too.
CREATE TRIGGER IF NOT EXISTS a_new_password_ends_passkeys AFTER UPDATE OF auth ON accounts
  BEGIN DELETE FROM passkeys WHERE account = NEW.id; END;
";
/// Where a browser turns a passkey into a code for the command line.
const PASSKEY_PAGE: &str = include_str!("passkey.html");
/// Frames waiting for a slow device; past this, relayed packets are dropped, as any full link does.
const QUEUE: usize = 512;
/// The bytes all of those may take, for one account and for everyone.
const ACCOUNT_BYTES: usize = 32 << 20;
const ALL_BYTES: usize = 1 << 30;
/// A device that takes longer than this to read one frame isn't reading.
const WRITE: Duration = Duration::from_secs(20);
/// A connection that stays silent this long is gone. Devices say something every 45 seconds.
pub const SILENCE: Duration = Duration::from_secs(75);
/// How long someone may take to sign in, typing a two-factor code included.
const STRANGER: Duration = Duration::from_secs(120);
const CONNECTIONS: usize = 10_000;
const CONNECTIONS_FROM_ONE_NETWORK: usize = 500;
const DEVICES: i64 = 1000;
/// A device that signed in but never came up is forgotten after this many seconds.
const UNUSED: u64 = 3600;
const HOUR: Duration = Duration::from_secs(3600);

pub struct Config {
    pub db: String,
    pub http: SocketAddr,
    pub udp: SocketAddr,
    /// The UDP port devices are told, when it is published under another number.
    pub public_udp: Option<u16>,
    /// Anyone may sign up. Otherwise only the first account ever can.
    pub open_signup: bool,
    /// Take the client's address from X-Forwarded-For.
    pub trust_proxy: bool,
    /// Has new accounts confirm their email address.
    pub mail: Option<Mail>,
}

/// A frame waiting to be written, with its share of the bytes that may.
struct Queued(Frame, #[allow(dead_code)] [OwnedSemaphorePermit; 2]);

struct Conn {
    serial: u64,
    tx: mpsc::Sender<Queued>,
}

struct Account {
    devices: HashMap<u64, Conn>,
    room: Arc<Semaphore>,
}

impl Default for Account {
    fn default() -> Self {
        Account { devices: HashMap::new(), room: Arc::new(Semaphore::new(ACCOUNT_BYTES)) }
    }
}

struct Server {
    db: Mutex<Connection>,
    online: Mutex<HashMap<i64, Account>>,
    limits: Mutex<HashMap<String, (u32, Instant)>>,
    networks: Mutex<HashMap<String, usize>>,
    room: Arc<Semaphore>,
    serial: AtomicU64,
    /// Makes the codes in confirmation mails.
    secret: Key,
    config: Config,
    udp_port: u16,
}

/// What a request failed with, as the device sees it.
struct Refused(Code, &'static str);

const SIGNED_OUT: Refused = Refused(Code::SignedOut, "this device was removed, so sign in again");
const DENIED: Refused = Refused(Code::Denied, "wrong email or password");

impl<E: std::error::Error> From<E> for Refused {
    fn from(e: E) -> Self {
        eprintln!("internal error: {e}");
        Refused(Code::Other, "something went wrong on the server")
    }
}

impl From<Refused> for Msg {
    fn from(Refused(code, text): Refused) -> Self {
        Msg::Error { code, text: text.into() }
    }
}

/// An account whose password, and two-factor code if it has one, were just given.
struct Proven {
    id: i64,
    sealed: Vec<u8>,
    totp: Option<Vec<u8>>,
    /// The same as the database has it.
    sealed_totp: Option<Vec<u8>>,
}

pub struct Running {
    pub http: SocketAddr,
    pub udp: SocketAddr,
    pub task: tokio::task::JoinHandle<()>,
}

pub async fn start(config: Config) -> Result<Running> {
    #[cfg(unix)] // for the server alone to read; SQLite gives its other files the same mode
    drop(std::os::unix::fs::OpenOptionsExt::mode(std::fs::OpenOptions::new().create(true).append(true), 0o600).open(&config.db)?);
    let db = Connection::open(&config.db)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(SCHEMA)?;
    // What 0.1 had no use for yet.
    for column in ["created INTEGER NOT NULL DEFAULT 0", "new_key BLOB"] {
        if db.prepare(&format!("SELECT {} FROM devices", column.split(' ').next().unwrap_or_default())).is_err() {
            db.execute(&format!("ALTER TABLE devices ADD COLUMN {column}"), [])?;
        }
    }
    empty_log(&db); // of what was deleted just before a crash
    let (http, udp) = (TcpListener::bind(config.http).await?, UdpSocket::bind(config.udp).await?);
    let (http_addr, udp_addr) = (http.local_addr()?, udp.local_addr()?);
    let server = Arc::new(Server {
        db: Mutex::new(db),
        online: Mutex::default(),
        limits: Mutex::default(),
        networks: Mutex::default(),
        room: Arc::new(Semaphore::new(ALL_BYTES)),
        serial: AtomicU64::new(1),
        secret: random(),
        udp_port: config.public_udp.unwrap_or(udp_addr.port()),
        config,
    });
    tokio::spawn(whoami(udp));
    // Who tried what has addresses in it, so it goes once it no longer counts.
    let counted = Arc::downgrade(&server);
    tokio::spawn(async move {
        while let Some(s) = counted.upgrade() {
            lock(&s.limits).retain(|_, (_, since)| since.elapsed() < HOUR);
            drop(s);
            tokio::time::sleep(HOUR / 12).await;
        }
    });
    let connections = Arc::new(Semaphore::new(CONNECTIONS));
    let task = tokio::spawn(async move {
        loop {
            match http.accept().await {
                Ok((stream, from)) => {
                    let Ok(one) = connections.clone().try_acquire_owned() else { continue }; // full: hang up
                    let server = server.clone();
                    tokio::spawn(async move {
                        let _ = server.serve(stream, from.ip()).await; // the other end left, or never spoke our protocol
                        drop(one);
                    });
                }
                Err(e) => {
                    eprintln!("accept: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await; // out of file descriptors
                }
            }
        }
    });
    Ok(Running { http: http_addr, udp: udp_addr, task })
}

/// Answers "what is my address?". The question must be at least as long as any answer, so this can't amplify a flood.
async fn whoami(udp: UdpSocket) {
    let mut buf = [0; 128];
    loop {
        let Ok((n, from)) = udp.recv_from(&mut buf).await else { continue };
        if n >= 64 && buf[0] == proto::WHOAMI {
            let seen = SocketAddr::new(from.ip().to_canonical(), from.port());
            let _ = udp.try_send_to(&[&[proto::YOUARE], &buf[1..9], seen.to_string().as_bytes()].concat(), from);
        }
    }
}

/// A poisoned lock only means another request panicked: the maps and SQLite's transactions are still sound.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What was deleted would stay readable in SQLite's files, and in new backups of them, until its log is full.
fn empty_log(db: &Connection) {
    let emptied = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0));
    if emptied != Ok(0) {
        eprintln!("what was deleted may still be in SQLite's log: {emptied:?}");
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Writes one frame, unless the other end doesn't take it.
async fn write(w: &mut (impl AsyncWriteExt + Unpin), f: &Frame) -> Result<()> {
    timeout(WRITE, proto::write(w, f)).await?
}

impl Server {
    async fn serve(&self, stream: TcpStream, from: IpAddr) -> Result<()> {
        stream.set_nodelay(true)?;
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let head = timeout(Duration::from_secs(10), proto::read_head(&mut r)).await??;
        let path = head.split(' ').nth(1).unwrap_or("");
        let upgrade = proto::header(&head, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("riftdoor"));
        if path != "/link" || !upgrade {
            let text = "text/plain".to_string();
            let (status, kind, body) = match path {
                "/health" => ("200 OK", text, "ok\n".into()),
                "/" => ("200 OK", text, "This is a Riftdoor server. Connect a device: https://riftdoor.com\n".into()),
                "/passkey" => {
                    let nonce = proto::hex::encode(&random::<16>());
                    let kind = format!(
                        "text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; \
                         style-src 'nonce-{nonce}'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
                         Cross-Origin-Opener-Policy: same-origin\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store"
                    );
                    ("200 OK", kind, PASSKEY_PAGE.replace("NONCE", &nonce))
                }
                _ => ("404 Not Found", text, "not found\n".into()),
            };
            let len = body.len();
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            );
            timeout(WRITE, w.write_all((head + &body).as_bytes())).await??;
            return Ok(w.shutdown().await?);
        }
        let forwarded = || proto::header(&head, "x-forwarded-for")?.rsplit(',').next()?.trim().parse().ok();
        let from = if self.config.trust_proxy { forwarded().unwrap_or(from) } else { from };
        let _counted = Counted::new(&self.networks, network(from, 4)).ok_or("too many connections from one network")?;
        w.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: riftdoor\r\n\r\n").await?;
        match timeout(STRANGER, self.greet(&mut r, &mut w, from)).await?? {
            Some((account, id, watch)) => self.session(r, w, account, id, watch).await,
            None => Ok(()),
        }
    }

    /// Until Hello: a few requests from someone we don't know yet.
    async fn greet(
        &self,
        r: &mut (impl AsyncReadExt + Unpin),
        w: &mut (impl AsyncWriteExt + Unpin),
        from: IpAddr,
    ) -> Result<Option<(i64, u64, bool)>> {
        for _ in 0..8 {
            let len = r.read_u32().await? as usize;
            let Frame::Msg(m) = proto::body(r, len, proto::MAX_STRANGER).await? else { return Err("not signed in".into()) };
            let reply = match m {
                Msg::Hello { token, watch } => match self.device(&token) {
                    Ok((account, id)) => return Ok(Some((account, id, watch))),
                    Err(e) => Err(e),
                },
                Msg::Signup { email, auth, sealed, code } => self.signup(&email, &auth, &sealed, code.as_deref(), from).await,
                Msg::Login { email, auth, code } => self.login(&email, &auth, code.as_deref(), from),
                Msg::LoginPasskey { passkey } => self.login_passkey(&passkey, from),
                _ => Err(Refused(Code::Other, "sign in first")),
            };
            write(w, &Frame::Msg(reply.unwrap_or_else(Msg::from))).await?;
        }
        Ok(None)
    }

    /// A signed-in connection, until either end leaves.
    async fn session(
        &self,
        mut r: impl AsyncReadExt + Unpin,
        mut w: impl AsyncWriteExt + Unpin + Send + 'static,
        account: i64,
        id: u64,
        watch: bool,
    ) -> Result<()> {
        let (tx, mut rx) = mpsc::channel::<Queued>(QUEUE);
        let serial = self.serial.fetch_add(1, Ordering::Relaxed);
        // Entered before the list is read, so whatever changes meanwhile is queued behind it.
        let room = {
            let mut online = lock(&self.online);
            if !watch {
                // Its last connection, if there still is one, ends with its queue.
                online.entry(account).or_default().devices.insert(id, Conn { serial, tx: tx.clone() });
            }
            online.get(&account).map_or_else(|| Account::default().room, |a| a.room.clone())
        };
        let leave = Leave { server: self, account, id, serial, watch };
        let first = match self.list(account, id) {
            Ok(list) => list,
            Err(e) => return write(&mut w, &Frame::Msg(e.into())).await,
        };
        let size = first.iter().map(|m| 64 + if let Msg::Peer { record: b, .. } | Msg::NewKey { sealed: b } = m { b.len() } else { 0 }).sum();
        let given = if let Some(Msg::NewKey { sealed }) = first.first() { Some(sealed.clone()) } else { None };
        let held = self.room(&room, size).ok_or("no memory left for another list")?;
        // Only `online` keeps a device's queue open, so taking it out of there ends the connection.
        let (replies, own) = (tx.downgrade(), watch.then_some(tx));
        let mut writer = tokio::spawn(async move {
            for m in first {
                write(&mut w, &Frame::Msg(m)).await?;
            }
            drop(held);
            while let Some(Queued(f, _)) = rx.recv().await {
                write(&mut w, &f).await?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(w.shutdown().await?)
        });
        let (mut asked, mut since, mut unlocked) = (0, Instant::now(), None);
        let read = async {
            loop {
                let len = timeout(SILENCE, r.read_u32()).await?? as usize;
                // Only a `Rekey` is larger than the rest, and that takes the password. Its bytes count like those that wait.
                let max = if unlocked.is_some() { proto::MAX_REKEY } else { proto::MAX_FRAME };
                let large = len > proto::MAX_FRAME && len <= max;
                let _held = if large { Some(self.room(&room, len).ok_or("no memory left for a large request")?) } else { None };
                match timeout(SILENCE, proto::body(&mut r, len, max)).await?? {
                    // Nothing real is this large, and a slow device's queue is ours to hold.
                    Frame::Packet(_, body) | Frame::Signal(_, body) if body.len() > 4096 => return Err("oversized frame".into()),
                    Frame::Packet(to, body) => self.pass(account, (id, serial), to, Frame::Packet(id, body))?,
                    Frame::Signal(to, body) => self.pass(account, (id, serial), to, Frame::Signal(id, body))?,
                    Frame::Msg(m) => {
                        let keepalive = m == Msg::Ok;
                        // More than a device ever asks: wait, rather than let it keep the database busy.
                        asked += 1;
                        if since.elapsed() > Duration::from_secs(10) {
                            (asked, since) = (1, Instant::now());
                        } else if asked > 20 {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                        let tx = replies.upgrade().ok_or("disconnected")?; // before anything is done for a device that is out
                        let reply = self.request(account, id, &given, &mut unlocked, m).unwrap_or_else(Msg::from);
                        let last = matches!(reply, Msg::Error { code: Code::SignedOut, .. });
                        // A device busy with a full queue of packets can do without the answer to a keepalive.
                        if (!self.queue(&room, &tx, Frame::Msg(reply)) && !keepalive) || last {
                            return Result::<()>::Ok(());
                        }
                    }
                }
            }
        };
        let done = tokio::select! { _ = read => false, _ = &mut writer => true };
        drop((leave, own));
        if !done {
            // Nothing holds the queue open now, so the writer ends when it's empty.
            let _ = timeout(Duration::from_secs(2), &mut writer).await;
            writer.abort();
        }
        Ok(())
    }

    fn room(&self, account: &Arc<Semaphore>, bytes: usize) -> Option<[OwnedSemaphorePermit; 2]> {
        let take = |s: &Arc<Semaphore>| s.clone().try_acquire_many_owned(bytes as u32).ok();
        Some([take(account)?, take(&self.room)?])
    }

    /// Queues a frame for a connection, if there's room.
    fn queue(&self, account: &Arc<Semaphore>, tx: &mpsc::Sender<Queued>, f: Frame) -> bool {
        let size = match &f {
            Frame::Packet(_, b) | Frame::Signal(_, b) => b.len(),
            Frame::Msg(Msg::Peer { record, .. }) => record.len(),
            Frame::Msg(_) => 0,
        };
        self.room(account, size + 64).is_some_and(|held| tx.try_send(Queued(f, held)).is_ok())
    }

    /// Hands a frame to another device of the same account, or drops it. The sender must still be that device, on that
    /// connection.
    fn pass(&self, account: i64, (from, serial): (u64, u64), to: u64, f: Frame) -> Result<()> {
        let online = lock(&self.online);
        let a = online.get(&account).filter(|a| a.devices.get(&from).is_some_and(|c| c.serial == serial)).ok_or("not online")?;
        if let Some(c) = a.devices.get(&to) {
            self.queue(&a.room, &c.tx, f);
        }
        Ok(())
    }

    /// `given`: the network key this connection began with. `unlocked`: what it may change that key of, having shown the
    /// password.
    fn request(&self, account: i64, id: u64, given: &Option<Vec<u8>>, unlocked: &mut Option<Proven>, m: Msg) -> Result<Msg, Refused> {
        if m == Msg::Ok {
            return Ok(Msg::Ok);
        }
        // Not only at Hello: the device, or the account, may be gone since.
        let there: bool =
            lock(&self.db)
                .query_row("SELECT EXISTS (SELECT 1 FROM devices WHERE id = ? AND account = ?)", params![id as i64, account], |r| r.get(0))?;
        if !there {
            return Err(SIGNED_OUT);
        }
        match m {
            Msg::Put { slot, record } => {
                if slot == 0 || slot == u16::MAX || record.len() > 1024 {
                    return Err(Refused(Code::Other, "bad address or record"));
                }
                // Not over the record that came with a newer network key: the others couldn't read this one.
                let sql = "UPDATE devices SET slot = ?, record = ? WHERE id = ? AND account = ? AND new_key IS ?";
                match lock(&self.db).execute(sql, params![slot, record, id as i64, account, given]) {
                    Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                        return Err(Refused(Code::SlotTaken, "another device has that address"));
                    }
                    Ok(0) => return Err(Refused(Code::Other, "the network key just changed, so connect again")),
                    n => n?,
                };
                self.announce(account, id, Msg::Peer { id, slot, record, online: true });
            }
            Msg::Remove { id: gone } => {
                if gone != id {
                    return Err(Refused(Code::Other, "removing another device takes a newer version of Riftdoor on this one"));
                }
                lock(&self.db).execute("DELETE FROM devices WHERE id = ? AND account = ?", params![gone as i64, account])?;
                self.hang_up(account, gone);
            }
            Msg::Unlock { auth, code } => {
                let a = self.check_again(&lock(&self.db), account, id, &auth, code.as_deref())?;
                return Ok(Msg::Vault { sealed: unlocked.insert(a).sealed.clone() });
            }
            Msg::Rekey { was, sealed, auth, devices } => {
                let a = unlocked.take().ok_or(Refused(Code::Denied, "this takes the password"))?;
                // More room than `Put` gives: a record can grow when it is written anew, and mustn't block this.
                let fits =
                    sealed.len() <= 1024 && devices.len() <= DEVICES as usize && devices.iter().all(|d| d.record.len().max(d.key.len()) <= 2048);
                if !(auth.is_empty() || auth.len() == 32) || !fits {
                    return Err(Refused(Code::Other, "bad request"));
                }
                self.rekey(&a, &was, &sealed, &auth, devices)?;
            }
            Msg::TwoFactor { auth, secret, code } => {
                let on = !secret.is_empty();
                if on && secret.len() != 20 {
                    return Err(Refused(Code::Other, "bad secret"));
                }
                // Turning it on is confirmed by a code from the new secret, turning it off by one from the old.
                let db = lock(&self.db); // for all of it: with another password by then, nothing would open that key
                self.check_again(&db, account, id, &auth, (!on).then_some(&code))?;
                let step = if on { totp_step(&secret, &code, now()) } else { Some(0) };
                let step = step.ok_or(Refused(Code::Denied, "that code is wrong"))?;
                let totp = on.then(|| crypto::seal(&totp_key(&auth), b"", &secret));
                db.execute("UPDATE accounts SET totp = ?, totp_step = ? WHERE id = ?", params![totp, step as i64, account])?;
            }
            Msg::Passkey { auth, code, passkey, sealed } => {
                let on = !passkey.is_empty();
                if on {
                    check_secrets(&passkey, &sealed)?;
                }
                let db = lock(&self.db); // for all of it: with another password by then, what this seals would open nothing
                self.check_again(&db, account, id, &auth, code.as_deref())?;
                if !on {
                    db.execute("DELETE FROM passkeys WHERE account = ?", [account])?;
                } else if db.execute(
                    "INSERT INTO passkeys (account, auth, sealed) SELECT ?1, ?2, ?3
                     WHERE (SELECT COUNT(*) FROM passkeys WHERE account = ?1) < ?4 ON CONFLICT DO NOTHING",
                    params![account, sha256(&[&passkey]), sealed, proto::MAX_PASSKEYS],
                )? == 0
                {
                    return Err(Refused(Code::Other, "a known passkey, or one too many: `riftdoor passkey off` removes them all"));
                }
            }
            Msg::Passkeys { .. } => {
                let count = lock(&self.db).query_row("SELECT COUNT(*) FROM passkeys WHERE account = ?", [account], |r| r.get(0))?;
                return Ok(Msg::Passkeys { count });
            }
            Msg::DeleteAccount { auth, code } => {
                self.check_again(&lock(&self.db), account, id, &auth, code.as_deref())?;
                lock(&self.db).execute("DELETE FROM accounts WHERE id = ?", [account])?;
                lock(&self.online).remove(&account);
                empty_log(&lock(&self.db));
            }
            _ => return Err(Refused(Code::Other, "unknown request")),
        }
        Ok(Msg::Ok)
    }

    /// Puts a new network key in place, and a new password if there is one, all at once or not at all. Devices that weren't
    /// given the key are out, those that no list shows included.
    fn rekey(&self, a: &Proven, was: &[u8], sealed: &[u8], auth: &[u8], devices: Vec<proto::Kept>) -> Result<(), Refused> {
        let gone: Vec<i64> = {
            let mut db = lock(&self.db);
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // Two at once would leave some devices with one key and the vault with the other, or undo a new second factor.
            let sql = "UPDATE accounts SET sealed = ? WHERE id = ? AND sealed = ? AND totp IS ?";
            if tx.execute(sql, params![sealed, a.id, was, a.sealed_totp])? == 0 {
                return Err(Refused(Code::Other, "another device changed the account just now, so try again"));
            }
            if !auth.is_empty() {
                let salt = random::<16>();
                let totp = a.totp.as_ref().map(|t| crypto::seal(&totp_key(auth), b"", t));
                let sql = "UPDATE accounts SET salt = ?, auth = ?, totp = ? WHERE id = ?";
                tx.execute(sql, params![salt, sha256(&[&salt, auth]), totp, a.id])?;
            }
            tx.execute("UPDATE devices SET new_key = NULL WHERE account = ?", [a.id])?;
            for d in devices {
                let sql = "UPDATE devices SET record = ?, new_key = ? WHERE id = ? AND account = ?";
                tx.execute(sql, params![d.record, d.key, d.id as i64, a.id])?;
            }
            let gone = tx
                .prepare("DELETE FROM devices WHERE account = ? AND new_key IS NULL RETURNING id")?
                .query_map([a.id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            tx.commit()?;
            gone
        };
        gone.into_iter().for_each(|d| self.hang_up(a.id, d as u64));
        // Everyone comes back as if from being offline, so there is one way to learn a new key.
        lock(&self.online).remove(&a.id);
        Ok(())
    }

    /// Ends a removed device's connection, which goes with its queue, and tells the others.
    fn hang_up(&self, account: i64, gone: u64) {
        lock(&self.online).get_mut(&account).and_then(|a| a.devices.remove(&gone));
        self.announce(account, gone, Msg::Gone { id: gone });
    }

    /// Tells every other online device of the account. One too slow to take it is disconnected, and catches up when it
    /// comes back.
    fn announce(&self, account: i64, about: u64, m: Msg) {
        if let Some(a) = lock(&self.online).get_mut(&account) {
            let room = a.room.clone();
            a.devices.retain(|&id, c| id == about || self.queue(&room, &c.tx, Frame::Msg(m.clone())));
        }
    }

    /// The latest network key if it ever changed, every other device, then `Ready`.
    fn list(&self, account: i64, me: u64) -> Result<Vec<Msg>, Refused> {
        type Row = (u64, Option<u16>, Option<Vec<u8>>, Option<Vec<u8>>);
        let rows: Vec<Row> = {
            let db = lock(&self.db);
            let old = now().saturating_sub(UNUSED) as i64;
            db.execute("DELETE FROM devices WHERE account = ? AND slot IS NULL AND created < ?", params![account, old])?;
            let mut q = db.prepare_cached("SELECT id, slot, record, iif(id = ?2, new_key, NULL) FROM devices WHERE account = ?1")?;
            q.query_map([account, me as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?
        };
        // It may have been removed since its token was looked up.
        let mine = rows.iter().find(|r| r.0 == me).ok_or(SIGNED_OUT)?;
        let new_key = mine.3.clone().map(|sealed| Msg::NewKey { sealed });
        let online = lock(&self.online);
        let is_online = |id: &u64| online.get(&account).is_some_and(|a| a.devices.contains_key(id));
        let others = rows.into_iter().filter(|r| r.0 != me);
        let peers = others.filter_map(|(id, slot, record, _)| Some(Msg::Peer { id, slot: slot?, record: record?, online: is_online(&id) }));
        Ok(new_key.into_iter().chain(peers).chain([Msg::Ready { udp: self.udp_port }]).collect())
    }

    fn device(&self, token: &[u8]) -> Result<(i64, u64), Refused> {
        let found = lock(&self.db)
            .query_row("SELECT account, id FROM devices WHERE token = ?", [sha256(&[token])], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))
            .optional()?;
        let (account, id) = found.ok_or(SIGNED_OUT)?;
        self.limit(format!("hello {id}"), 600)?;
        Ok((account, id))
    }

    async fn signup(&self, email: &str, auth: &[u8], sealed: &[u8], code: Option<&str>, from: IpAddr) -> Result<Msg, Refused> {
        self.limit(format!("signup {}", network(from, 3)), 20)?; // two for each, if there is mail
        check_secrets(auth, sealed)?;
        let email = normal_email(email);
        if !mail::valid(&email) {
            return Err(Refused(Code::Other, "that isn't an email address"));
        }
        let closed = |db: &Connection| -> Result<(), Refused> {
            let claimed = "SELECT EXISTS (SELECT 1 FROM accounts) OR EXISTS (SELECT 1 FROM claimed)";
            if !self.config.open_signup && db.query_row(claimed, [], |r| r.get(0))? {
                return Err(Refused(Code::Other, "this server isn't taking new accounts"));
            }
            Ok(())
        };
        closed(&lock(&self.db))?;
        // First of all, so that only whoever reads its mail learns whether an address has an account.
        self.confirm(&email, auth, code, from).await?;
        let salt = random::<16>();
        // Random, and so never the same as a deleted account's.
        let account = (u64::from_be_bytes(random()) >> 1) as i64;
        let mut db = lock(&self.db);
        {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            closed(&tx)?;
            let n = tx.execute(
                "INSERT INTO accounts (id, email, salt, auth, sealed) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
                params![account, email, salt, sha256(&[&salt, auth]), sealed],
            )?;
            if n == 0 {
                return Err(Refused(Code::Other, "that email already has an account, so log in instead"));
            }
            tx.execute("INSERT OR IGNORE INTO claimed VALUES (1)", [])?;
            tx.commit()?;
        }
        self.add_device(&db, account, sealed, vec![])
    }

    /// That whoever signs up reads the address's mail, if this server sends any. It's asked once, before there is an
    /// account, and opens nothing later: a password stays impossible to reset.
    async fn confirm(&self, email: &str, auth: &[u8], code: Option<&str>, from: IpAddr) -> Result<(), Refused> {
        let Some(mail) = &self.config.mail else { return Ok(()) };
        let step = now() / 900;
        if let Some(code) = code {
            let code = code.trim().to_lowercase();
            let right = [step, step - 1].iter().any(|&s| same(mail_code(&self.secret, email, auth, s).as_bytes(), code.as_bytes()));
            return if right {
                Ok(())
            } else {
                Err(Refused(Code::Confirm, "that code is wrong, or older than 15 minutes: run signup again for a new one"))
            };
        }
        self.limit(format!("mail {email}"), 5)?;
        // Whatever happens, not a flood in our name, nor one network using up everyone's share of that.
        let range = match from.to_canonical() {
            IpAddr::V4(v4) => format!("{:?}", &v4.octets()[..3]),
            v6 => network(v6, 3),
        };
        self.limit(format!("mail from {range}"), 50)?;
        self.limit("mail".into(), 1000).inspect_err(|_| eprintln!("confirmation mail: 1000 this hour, so no more until the next"))?;
        // SQLite writes the date, but has no names for months.
        let date = "SELECT strftime('%d ', 'now') || substr('JanFebMarAprMayJunJulAugSepOctNovDec', 3 * strftime('%m', 'now') - 2, 3) \
                    || strftime(' %Y %H:%M:%S +0000', 'now')";
        let date: String = lock(&self.db).query_row(date, [], |r| r.get(0))?;
        if let Err(e) = mail.send(email, &date, &mail_code(&self.secret, email, auth, step)).await {
            eprintln!("confirmation mail: {e}");
            return Err(Refused(Code::Other, "the confirmation mail couldn't be sent: check the address, or try again later"));
        }
        Err(Refused(
            Code::Confirm,
            "we mailed a code to that address, to confirm that it's yours. If this version of Riftdoor doesn't ask for it, update it and sign up again",
        ))
    }

    /// A passkey's secret can't be guessed, and needs the owner's finger, face or PIN, so there is no code to ask for.
    fn login_passkey(&self, passkey: &[u8], from: IpAddr) -> Result<Msg, Refused> {
        self.limit(format!("login {}", network(from, 4)), 30)?;
        let db = lock(&self.db); // for both, as in `login`
        let sql = "SELECT account, accounts.sealed, passkeys.sealed FROM passkeys JOIN accounts ON accounts.id = account WHERE passkeys.auth = ?";
        let row: Option<(i64, Vec<u8>, Vec<u8>)> = db.query_row(sql, [sha256(&[passkey])], |r| r.try_into()).optional()?;
        let (account, sealed, key) = row.ok_or(Refused(
            Code::Denied,
            "no account here has that passkey. A new password ends the passkeys from before it, so try a newer one, or the password",
        ))?;
        self.add_device(&db, account, &sealed, key)
    }

    fn login(&self, email: &str, auth: &[u8], code: Option<&str>, from: IpAddr) -> Result<Msg, Refused> {
        // Guesses are counted by where they come from, never by account: that would let anyone lock its owner out.
        self.limit(format!("login {}", network(from, 4)), 30)?;
        // One lock for both, so that a password or network key that changes meanwhile finds the device there, or not at all.
        let db = lock(&self.db);
        let a = self.check(&db, "email", &normal_email(email), auth, code)?;
        self.add_device(&db, a.id, &a.sealed, vec![])
    }

    fn add_device(&self, db: &Connection, account: i64, sealed: &[u8], passkey: Vec<u8>) -> Result<Msg, Refused> {
        let (token, id) = (random::<32>(), u64::from_be_bytes(random()));
        let n = db.execute(
            "INSERT INTO devices (id, account, token, created) SELECT ?1, ?2, ?3, ?4 WHERE (SELECT count(*) FROM devices WHERE account = ?2) < ?5",
            params![id as i64, account, sha256(&[&token]), now() as i64, DEVICES],
        )?;
        if n == 0 {
            return Err(Refused(Code::Other, "this account has 1000 devices, so remove one first"));
        }
        Ok(Msg::Session { token: token.to_vec(), id, sealed: sealed.to_vec(), passkey })
    }

    /// `check` for a device that is signed in. Wrong tries count for it alone, so a stolen one can't use up those of the
    /// device it is about to be removed from.
    fn check_again(&self, db: &Connection, account: i64, id: u64, auth: &[u8], code: Option<&str>) -> Result<Proven, Refused> {
        let tries = format!("check {id}");
        self.limit(tries.clone(), 20)?;
        let a = self.check(db, "id", &account, auth, code)?;
        lock(&self.limits).remove(&tries);
        Ok(a)
    }

    /// The password, and the two-factor code if the account has one. Each code works once. An account that doesn't exist
    /// takes as long, and gets the same answer, as a wrong password.
    fn check(&self, db: &Connection, column: &str, value: &dyn ToSql, auth: &[u8], code: Option<&str>) -> Result<Proven, Refused> {
        type Row = (i64, Vec<u8>, Vec<u8>, Vec<u8>, Option<Vec<u8>>, i64);
        let sql = format!("SELECT id, salt, auth, sealed, totp, totp_step FROM accounts WHERE {column} = ?");
        let row: Option<Row> = db.prepare_cached(&sql)?.query_row([value], |r| r.try_into()).optional()?;
        let (id, salt, hash, sealed, sealed_totp, last) = row.unwrap_or((0, vec![0; 16], vec![0; 32], vec![], None, 0));
        if !same(&sha256(&[&salt, auth]), &hash) {
            return Err(DENIED);
        }
        // Sealed with what only the password gives, so a copy of the database doesn't have the second factor either.
        let open = |t: &Vec<u8>| crypto::open(&totp_key(auth), b"", t).ok_or(Refused(Code::Other, "the two-factor key is damaged"));
        let totp = sealed_totp.as_ref().map(open).transpose()?;
        if let Some(secret) = &totp {
            let code = code.ok_or(Refused(Code::NeedCode, "this account needs its two-factor code"))?;
            // Counted by account, since only someone who has the password gets here.
            let key = format!("code {id}");
            if lock(&self.limits).get(&key).is_some_and(|(n, since)| *n >= 10 && since.elapsed() < HOUR) {
                return Err(Refused(Code::Other, "too many wrong codes, so wait an hour"));
            }
            let Some(step) = totp_step(secret, code, now()).filter(|&s| s as i64 > last) else {
                self.limit(key, 10)?;
                return Err(Refused(Code::Denied, "that code is wrong or already used"));
            };
            db.execute("UPDATE accounts SET totp_step = ? WHERE id = ?", params![step as i64, id])?;
        }
        Ok(Proven { id, sealed, totp, sealed_totp })
    }

    /// At most `max` an hour for `key`.
    fn limit(&self, key: String, max: u32) -> Result<(), Refused> {
        let mut limits = lock(&self.limits);
        if limits.len() > 100_000 {
            limits.retain(|_, (_, since)| since.elapsed() < HOUR);
            if limits.len() > 100_000 {
                limits.clear(); // whoever filled it has that many networks to try from anyway
            }
        }
        let (n, since) = limits.entry(key).or_insert((0, Instant::now()));
        if since.elapsed() >= HOUR {
            (*n, *since) = (0, Instant::now());
        }
        *n += 1;
        if *n > max { Err(Refused(Code::Other, "too many tries, so wait an hour")) } else { Ok(()) }
    }
}

fn totp_key(auth: &[u8]) -> crypto::Key {
    derive(auth, b"", &[b"riftdoor totp"])
}

/// Who a limit counts: one IPv4 address, or this many 16-bit words of an IPv6 one. A home has at least 4, and a customer
/// of a hosting company up to 3.
fn network(ip: IpAddr, words: usize) -> String {
    match ip.to_canonical() {
        IpAddr::V6(v6) => format!("{:x?}", &v6.segments()[..words]),
        v4 => v4.to_string(),
    }
}

#[allow(deprecated)] // ring's constant-time comparison has no other home yet
fn same(a: &[u8], b: &[u8]) -> bool {
    ring::constant_time::verify_slices_are_equal(a, b).is_ok()
}

fn check_secrets(auth: &[u8], sealed: &[u8]) -> Result<(), Refused> {
    if auth.len() == 32 && sealed.len() <= 512 { Ok(()) } else { Err(Refused(Code::Other, "bad request")) }
}

/// One of a network's connections, for as long as it lasts.
struct Counted<'a>(&'a Mutex<HashMap<String, usize>>, String);

impl<'a> Counted<'a> {
    fn new(all: &'a Mutex<HashMap<String, usize>>, network: String) -> Option<Self> {
        let mut counts = lock(all);
        let n = counts.entry(network.clone()).or_default();
        if *n >= CONNECTIONS_FROM_ONE_NETWORK {
            return None;
        }
        *n += 1;
        Some(Counted(all, network))
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        let mut counts = lock(self.0);
        if let Some(n) = counts.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.1);
            }
        }
    }
}

/// Takes a device offline when its connection ends, however it ends.
struct Leave<'a> {
    server: &'a Server,
    account: i64,
    id: u64,
    serial: u64,
    watch: bool,
}

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        let Leave { server, account, id, .. } = *self;
        {
            let mut online = lock(&server.online);
            let Some(a) = online.get_mut(&account) else { return };
            // A newer connection of the same device may already have taken its place.
            if self.watch || a.devices.get(&id).is_none_or(|c| c.serial != self.serial) {
                return;
            }
            a.devices.remove(&id);
            if a.devices.is_empty() {
                online.remove(&account);
                return;
            }
        }
        let row = lock(&server.db)
            .query_row("SELECT slot, record FROM devices WHERE id = ? AND slot IS NOT NULL", [id as i64], |r| Ok((r.get(0)?, r.get(1)?)));
        let Ok((slot, record)) = row else { return };
        // It may have come back meanwhile, and said so.
        let mut online = lock(&server.online);
        if let Some(a) = online.get_mut(&account).filter(|a| !a.devices.contains_key(&id)) {
            let (room, m) = (a.room.clone(), Msg::Peer { id, slot, record, online: false });
            a.devices.retain(|_, c| server.queue(&room, &c.tx, Frame::Msg(m.clone())));
        }
    }
}
