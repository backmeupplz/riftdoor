//! The server: accounts, which devices are online, and passing sealed bytes between them. It never holds a key that
//! opens anything. One HTTP port (put it behind an HTTPS proxy) and one UDP port that tells devices their public address.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;

use crate::Result;
use crate::crypto::{normal_email, random, sha256, totp_step};
use crate::proto::{self, Code, Frame, Msg};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA secure_delete = ON;
CREATE TABLE IF NOT EXISTS accounts (
  id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, salt BLOB NOT NULL, auth BLOB NOT NULL, sealed BLOB NOT NULL,
  totp BLOB, totp_step INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS devices (
  id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE, token BLOB NOT NULL UNIQUE,
  slot INTEGER, record BLOB, UNIQUE (account, slot)
) STRICT;
";
/// Frames waiting for a slow device; past this, relayed packets are dropped, as any full link does.
const QUEUE: usize = 512;
/// A connection that stays silent this long is gone. Devices say something every 45 seconds.
pub const SILENCE: Duration = Duration::from_secs(75);

pub struct Config {
    pub db: String,
    pub http: SocketAddr,
    pub udp: SocketAddr,
    /// The UDP port devices are told, when it is published under another number.
    pub public_udp: Option<u16>,
    /// Anyone may sign up. Otherwise only the first account can.
    pub open_signup: bool,
    /// Take the client's address from X-Forwarded-For.
    pub trust_proxy: bool,
}

struct Conn {
    serial: u64,
    tx: mpsc::Sender<Frame>,
}

type Online = HashMap<i64, HashMap<u64, Conn>>;

struct Server {
    db: Mutex<Connection>,
    online: Mutex<Online>,
    limits: Mutex<HashMap<String, (u32, Instant)>>,
    serial: AtomicU64,
    config: Config,
    udp_port: u16,
}

/// What a request failed with, as the device sees it.
struct Refused(Code, &'static str);

impl<E: std::error::Error> From<E> for Refused {
    fn from(e: E) -> Self {
        eprintln!("internal error: {e}");
        Refused(Code::Other, "something went wrong on the server")
    }
}

pub struct Running {
    pub http: SocketAddr,
    pub udp: SocketAddr,
    pub task: tokio::task::JoinHandle<()>,
}

pub async fn start(config: Config) -> Result<Running> {
    let db = Connection::open(&config.db)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(SCHEMA)?;
    let (http, udp) = (TcpListener::bind(config.http).await?, UdpSocket::bind(config.udp).await?);
    let (http_addr, udp_addr) = (http.local_addr()?, udp.local_addr()?);
    let server = Arc::new(Server {
        db: Mutex::new(db),
        online: Mutex::default(),
        limits: Mutex::default(),
        serial: AtomicU64::new(1),
        udp_port: config.public_udp.unwrap_or(udp_addr.port()),
        config,
    });
    tokio::spawn(whoami(udp));
    let task = tokio::spawn(async move {
        loop {
            match http.accept().await {
                Ok((stream, from)) => {
                    let server = server.clone();
                    tokio::spawn(async move {
                        let _ = server.serve(stream, from.ip()).await; // the other end left, or never spoke our protocol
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

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Server {
    async fn serve(&self, stream: TcpStream, from: IpAddr) -> Result<()> {
        stream.set_nodelay(true)?;
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let head = tokio::time::timeout(Duration::from_secs(10), proto::read_head(&mut r)).await??;
        let path = head.split(' ').nth(1).unwrap_or("");
        let upgrade = proto::header(&head, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("riftdoor"));
        if path != "/link" || !upgrade {
            let (status, body) = match path {
                "/health" => ("200 OK", "ok\n"),
                "/" => ("200 OK", "This is a Riftdoor server. Connect a device: https://riftdoor.com\n"),
                _ => ("404 Not Found", "not found\n"),
            };
            let len = body.len();
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
            w.write_all((head + body).as_bytes()).await?;
            return Ok(w.shutdown().await?);
        }
        let forwarded = || proto::header(&head, "x-forwarded-for")?.rsplit(',').next()?.trim().parse().ok();
        let from = if self.config.trust_proxy { forwarded().unwrap_or(from) } else { from };
        w.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: riftdoor\r\n\r\n").await?;

        // Until Hello: a few requests from someone we don't know yet.
        for _ in 0..8 {
            let f = tokio::time::timeout(Duration::from_secs(30), proto::read(&mut r)).await??;
            let Frame::Msg(m) = f else { return Err("not signed in".into()) };
            let reply = match m {
                Msg::Hello { token, watch } => match self.device(&token) {
                    Ok((account, id)) => return self.session(r, w, account, id, watch).await,
                    Err(e) => Err(e),
                },
                Msg::Signup { email, auth, sealed } => self.signup(&email, &auth, &sealed, from),
                Msg::Login { email, auth, code } => self.login(&email, &auth, code.as_deref(), from),
                _ => Err(Refused(Code::Other, "sign in first")),
            };
            proto::write(&mut w, &Frame::Msg(reply.unwrap_or_else(|e| Msg::Error { code: e.0, text: e.1.into() }))).await?;
        }
        Ok(())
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
        let (tx, mut rx) = mpsc::channel(QUEUE);
        let serial = self.serial.fetch_add(1, Ordering::Relaxed);
        // The list is read and this connection entered under one lock, so no change falls between the two.
        let first = {
            let mut online = lock(&self.online);
            let devices = online.entry(account).or_default();
            if !watch {
                devices.insert(id, Conn { serial, tx: tx.clone() });
            }
            let list = self.list(account, id, devices);
            if devices.is_empty() {
                online.remove(&account);
            }
            list
        };
        let leave = Leave { server: self, account, id, serial, watch };
        let first = first?;
        // Only `online` keeps a device's queue open, so taking it out of there ends the connection.
        let (replies, _own) = (tx.downgrade(), watch.then_some(tx));
        let mut writer = tokio::spawn(async move {
            for m in first {
                if proto::write(&mut w, &Frame::Msg(m)).await.is_err() {
                    return;
                }
            }
            while let Some(f) = rx.recv().await {
                if proto::write(&mut w, &f).await.is_err() {
                    return;
                }
            }
            let _ = w.shutdown().await;
        });
        loop {
            let f = tokio::select! {
                f = tokio::time::timeout(SILENCE, proto::read(&mut r)) => f??,
                _ = &mut writer => break,
            };
            match f {
                // Nothing real is this large, and a slow device's queue is ours to hold.
                Frame::Packet(_, body) | Frame::Signal(_, body) if body.len() > 4096 => break,
                Frame::Packet(to, body) => self.pass(account, to, Frame::Packet(id, body)),
                Frame::Signal(to, body) => self.pass(account, to, Frame::Signal(id, body)),
                Frame::Msg(m) => {
                    let keepalive = m == Msg::Ok;
                    let reply = self.request(account, id, m).unwrap_or_else(|e| Msg::Error { code: e.0, text: e.1.into() });
                    // A device busy with a full queue of packets can do without the answer to a keepalive.
                    if replies.upgrade().is_none_or(|tx| tx.try_send(Frame::Msg(reply)).is_err() && !keepalive) {
                        break;
                    }
                }
            }
        }
        drop(leave);
        writer.abort();
        Ok(())
    }

    /// Hands a frame to another device of the same account, or drops it.
    fn pass(&self, account: i64, to: u64, f: Frame) {
        if let Some(c) = lock(&self.online).get(&account).and_then(|d| d.get(&to)) {
            let _ = c.tx.try_send(f);
        }
    }

    fn request(&self, account: i64, id: u64, m: Msg) -> Result<Msg, Refused> {
        match m {
            Msg::Ok => {}
            Msg::Put { slot, record } => {
                if slot == 0 || slot == u16::MAX || record.len() > 1024 {
                    return Err(Refused(Code::Other, "bad address or record"));
                }
                let sql = "UPDATE devices SET slot = ?, record = ? WHERE id = ?";
                match lock(&self.db).execute(sql, params![slot, record, id as i64]) {
                    Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                        return Err(Refused(Code::SlotTaken, "another device has that address"));
                    }
                    n => n?,
                };
                let mut online = lock(&self.online);
                self.announce(&mut online, account, id, Msg::Peer { id, slot, record, online: true });
            }
            Msg::Remove { id: gone } => {
                let n = lock(&self.db).execute("DELETE FROM devices WHERE id = ? AND account = ?", params![gone as i64, account])?;
                if n == 0 {
                    return Err(Refused(Code::Other, "no such device"));
                }
                let mut online = lock(&self.online);
                online.get_mut(&account).and_then(|d| d.remove(&gone)); // its connection ends with its channel
                self.announce(&mut online, account, gone, Msg::Gone { id: gone });
            }
            Msg::Password { auth, code, new_auth, sealed } => {
                check_secrets(&new_auth, &sealed)?;
                self.check(account, &auth, code.as_deref())?;
                let salt = random::<16>();
                lock(&self.db).execute(
                    "UPDATE accounts SET salt = ?, auth = ?, sealed = ? WHERE id = ?",
                    params![salt, sha256(&[&salt, &new_auth]), sealed, account],
                )?;
            }
            Msg::TwoFactor { auth, secret, code } => {
                let on = !secret.is_empty();
                // Turning it on is confirmed by a code from the new secret, turning it off by one from the old.
                self.check(account, &auth, (!on).then_some(&code))?;
                let step = if on { totp_step(&secret, &code, now()) } else { Some(0) };
                let step = step.ok_or(Refused(Code::Denied, "that code is wrong"))?;
                if on && secret.len() != 20 {
                    return Err(Refused(Code::Other, "bad secret"));
                }
                lock(&self.db)
                    .execute("UPDATE accounts SET totp = ?, totp_step = ? WHERE id = ?", params![on.then_some(secret), step as i64, account])?;
            }
            Msg::DeleteAccount { auth, code } => {
                self.check(account, &auth, code.as_deref())?;
                lock(&self.db).execute("DELETE FROM accounts WHERE id = ?", [account])?;
                lock(&self.online).remove(&account);
            }
            _ => return Err(Refused(Code::Other, "unknown request")),
        }
        Ok(Msg::Ok)
    }

    /// Tells every other online device of the account. One too slow to take it is disconnected, and catches up when it
    /// comes back.
    fn announce(&self, online: &mut Online, account: i64, about: u64, m: Msg) {
        if let Some(devices) = online.get_mut(&account) {
            devices.retain(|&id, c| id == about || c.tx.try_send(Frame::Msg(m.clone())).is_ok());
        }
    }

    /// Every other device, then `Ready`.
    fn list(&self, account: i64, me: u64, online: &HashMap<u64, Conn>) -> Result<Vec<Msg>> {
        let db = lock(&self.db);
        let mut q = db.prepare_cached("SELECT id, slot, record FROM devices WHERE account = ? AND slot IS NOT NULL")?;
        let mut rows = q.query([account])?;
        let (mut out, mut mine) = (Vec::new(), None);
        while let Some(row) = rows.next()? {
            let (id, slot) = (row.get::<_, i64>(0)? as u64, row.get(1)?);
            if id == me {
                mine = Some(slot);
            } else {
                out.push(Msg::Peer { id, slot, record: row.get(2)?, online: online.contains_key(&id) });
            }
        }
        out.push(Msg::Ready { slot: mine, udp: self.udp_port });
        Ok(out)
    }

    fn device(&self, token: &[u8]) -> Result<(i64, u64), Refused> {
        lock(&self.db)
            .query_row("SELECT account, id FROM devices WHERE token = ?", [sha256(&[token])], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))
            .optional()?
            .ok_or(Refused(Code::SignedOut, "this device was removed, so sign in again"))
    }

    fn signup(&self, email: &str, auth: &[u8], sealed: &[u8], from: IpAddr) -> Result<Msg, Refused> {
        self.limit(format!("signup {}", network(from)), 10)?;
        check_secrets(auth, sealed)?;
        let email = normal_email(email);
        let valid =
            email.len() <= 254 && !email.contains(char::is_whitespace) && email.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
        if !valid {
            return Err(Refused(Code::Other, "that isn't an email address"));
        }
        let salt = random::<16>();
        let account = {
            let mut db = lock(&self.db);
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !self.config.open_signup && tx.query_row("SELECT EXISTS (SELECT 1 FROM accounts)", [], |r| r.get(0))? {
                return Err(Refused(Code::Other, "this server isn't taking new accounts"));
            }
            let n = tx.execute(
                "INSERT INTO accounts (email, salt, auth, sealed) VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
                params![email, salt, sha256(&[&salt, auth]), sealed],
            )?;
            if n == 0 {
                return Err(Refused(Code::Other, "that email already has an account, so log in instead"));
            }
            let id = tx.last_insert_rowid();
            tx.commit()?;
            id
        };
        self.add_device(account, sealed)
    }

    fn login(&self, email: &str, auth: &[u8], code: Option<&str>, from: IpAddr) -> Result<Msg, Refused> {
        self.limit(format!("login {}", network(from)), 60)?;
        let row = lock(&self.db)
            .query_row("SELECT id, sealed FROM accounts WHERE email = ?", [normal_email(email)], |r| Ok((r.get(0)?, r.get::<_, Vec<u8>>(1)?)))
            .optional()?;
        let (account, sealed) = row.ok_or(Refused(Code::Denied, "wrong email or password"))?;
        self.check(account, auth, code)?;
        self.add_device(account, &sealed)
    }

    fn add_device(&self, account: i64, sealed: &[u8]) -> Result<Msg, Refused> {
        let (token, id) = (random::<32>(), u64::from_be_bytes(random()));
        lock(&self.db).execute("INSERT INTO devices (id, account, token) VALUES (?, ?, ?)", params![id as i64, account, sha256(&[&token])])?;
        Ok(Msg::Session { token: token.to_vec(), id, sealed: sealed.to_vec() })
    }

    /// The password, and the two-factor code if the account has one. Each code works once.
    fn check(&self, account: i64, auth: &[u8], code: Option<&str>) -> Result<(), Refused> {
        // Counted per account, so guesses can't be spread over many addresses.
        self.limit(format!("check {account}"), 30)?;
        let db = lock(&self.db);
        let (salt, hash, secret, last): (Vec<u8>, Vec<u8>, Option<Vec<u8>>, i64) =
            db.query_row("SELECT salt, auth, totp, totp_step FROM accounts WHERE id = ?", [account], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        #[allow(deprecated)] // ring's constant-time comparison has no other home yet
        ring::constant_time::verify_slices_are_equal(&sha256(&[&salt, auth]), &hash).map_err(|_| Refused(Code::Denied, "wrong email or password"))?;
        if let Some(secret) = secret {
            let code = code.ok_or(Refused(Code::NeedCode, "this account needs its two-factor code"))?;
            let step = totp_step(&secret, code, now()).filter(|&s| s as i64 > last);
            let step = step.ok_or(Refused(Code::Denied, "that code is wrong or already used"))?;
            db.execute("UPDATE accounts SET totp_step = ? WHERE id = ?", params![step as i64, account])?;
        }
        drop(db);
        lock(&self.limits).remove(&format!("check {account}"));
        Ok(())
    }

    /// At most `max` an hour for `key`.
    fn limit(&self, key: String, max: u32) -> Result<(), Refused> {
        const HOUR: Duration = Duration::from_secs(3600);
        let mut limits = lock(&self.limits);
        if limits.len() > 100_000 {
            limits.retain(|_, (_, since)| since.elapsed() < HOUR);
        }
        let (n, since) = limits.entry(key).or_insert((0, Instant::now()));
        if since.elapsed() >= HOUR {
            (*n, *since) = (0, Instant::now());
        }
        *n += 1;
        if *n > max { Err(Refused(Code::Other, "too many tries, so wait an hour")) } else { Ok(()) }
    }
}

/// Who a limit counts: one IPv4 address, or a home's worth of IPv6 ones.
fn network(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V6(v6) => format!("{:x?}", &v6.segments()[..4]),
        v4 => v4.to_string(),
    }
}

fn check_secrets(auth: &[u8], sealed: &[u8]) -> Result<(), Refused> {
    if auth.len() == 32 && sealed.len() <= 256 { Ok(()) } else { Err(Refused(Code::Other, "bad request")) }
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
        let mut online = lock(&self.server.online);
        let Some(devices) = online.get_mut(&self.account) else { return };
        // A newer connection of the same device may already have taken its place.
        if self.watch || devices.get(&self.id).is_some_and(|c| c.serial != self.serial) {
            return;
        }
        devices.remove(&self.id);
        if devices.is_empty() {
            online.remove(&self.account);
            return;
        }
        let row = lock(&self.server.db)
            .query_row("SELECT slot, record FROM devices WHERE id = ? AND slot IS NOT NULL", [self.id as i64], |r| Ok((r.get(0)?, r.get(1)?)));
        if let Ok((slot, record)) = row {
            self.server.announce(&mut online, self.account, self.id, Msg::Peer { id: self.id, slot, record, online: false });
        }
    }
}
