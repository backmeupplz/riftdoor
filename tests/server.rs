//! What the server must hold against its own users and strangers. From the review of 5886cd1.

use std::path::PathBuf;
use std::time::Duration;

use riftdoor::link::{Link, connect};
use riftdoor::proto::{self, Code, Frame, Kept, Msg};
use riftdoor::{crypto, server};
use tokio::time::timeout;

struct Srv {
    url: String,
    dir: PathBuf,
}

impl Drop for Srv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn folder() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("riftdoor-server-{:016x}", u64::from_be_bytes(crypto::random())));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn start_with(open_signup: bool) -> Srv {
    start_in(folder(), open_signup).await
}

async fn start_in(dir: PathBuf, open_signup: bool) -> Srv {
    let local = "127.0.0.1:0".parse().unwrap();
    let db = dir.join("server.db").to_str().unwrap().into();
    let s =
        server::start(server::Config { db, http: local, udp: local, public_udp: None, open_signup, trust_proxy: false, mail: None }).await.unwrap();
    Srv { url: format!("http://{}", s.http), dir }
}

async fn start() -> Srv {
    start_with(true).await
}

fn signup(email: &str, auth: u8) -> Msg {
    Msg::Signup { email: email.into(), auth: vec![auth; 32], sealed: vec![0; 60], code: None }
}

fn login(email: &str, auth: u8) -> Msg {
    Msg::Login { email: email.into(), auth: vec![auth; 32], code: None }
}

impl Srv {
    /// All that's in the database's files.
    fn stored(&self) -> Vec<u8> {
        ["server.db", "server.db-wal"].iter().flat_map(|f| std::fs::read(self.dir.join(f)).unwrap_or_default()).collect()
    }

    async fn say(&self, m: Msg) -> Msg {
        let mut link = connect(&self.url, &mut Vec::new()).await.unwrap();
        link.send(m).await.unwrap();
        link.next().await.unwrap()
    }

    async fn session(&self, m: Msg) -> (Vec<u8>, u64) {
        match self.say(m).await {
            Msg::Session { token, id, .. } => (token, id),
            m => panic!("{m:?}"),
        }
    }

    /// A signed-in connection that has read its device list.
    async fn hello(&self, token: &[u8], watch: bool) -> (Link, Vec<u64>) {
        let mut link = connect(&self.url, &mut Vec::new()).await.unwrap();
        link.send(Msg::Hello { token: token.to_vec(), watch }).await.unwrap();
        let mut ids = Vec::new();
        loop {
            match link.next().await.unwrap() {
                Msg::Peer { id, .. } => ids.push(id),
                Msg::Ready { .. } => return (link, ids),
                Msg::NewKey { .. } => {}
                m => panic!("{m:?}"),
            }
        }
    }
}

async fn ask(link: &mut Link, m: Msg) -> Msg {
    link.send(m).await.unwrap();
    link.next().await.unwrap()
}

fn code(m: Msg) -> Code {
    match m {
        Msg::Error { code, .. } => code,
        m => panic!("expected a refusal: {m:?}"),
    }
}

/// Nothing but keepalives' answers may arrive.
async fn hears_nothing(link: &mut Link) {
    let heard = timeout(Duration::from_millis(500), proto::read(&mut link.r)).await;
    assert!(heard.is_err(), "{heard:?}");
}

/// A command's change of the network key, and of the password too if there's a new one. Whoever isn't in `stay` is out.
async fn rekey(link: &mut Link, auth: u8, code: Option<String>, new: Option<u8>, stay: &[u64]) -> Msg {
    let was = match ask(link, Msg::Unlock { auth: vec![auth; 32], code }).await {
        Msg::Vault { sealed } => sealed,
        m => return m,
    };
    let devices = stay.iter().map(|&id| Kept { id, record: vec![5; 40], key: vec![6; 40] }).collect();
    ask(link, Msg::Rekey { was, sealed: crypto::random::<60>().to_vec(), auth: new.map_or(vec![], |n| vec![n; 32]), devices }).await
}

#[tokio::test]
async fn a_removed_device_loses_its_open_connections() {
    let s = start().await;
    let (token_a, a) = s.session(signup("owner@example.com", 1)).await;
    let (token_b, b) = s.session(login("owner@example.com", 1)).await;
    let (mut command, _) = s.hello(&token_b, true).await;
    let (mut device, _) = s.hello(&token_b, false).await;
    let (mut owner, _) = s.hello(&token_a, false).await;
    // A command's connection isn't the device's: it can't relay.
    let (mut other, _) = s.hello(&token_b, true).await;
    proto::write(&mut other.w, &Frame::Packet(a, vec![9; 10])).await.unwrap();
    hears_nothing(&mut owner).await;

    let (mut cmd, _) = s.hello(&token_a, true).await;
    assert_eq!(rekey(&mut cmd, 1, None, None, &[a]).await, Msg::Ok);
    assert_eq!(owner.next().await.unwrap(), Msg::Gone { id: b });
    assert_eq!(code(ask(&mut command, Msg::Put { slot: 9, record: vec![7; 40] }).await), Code::SignedOut);
    assert!(timeout(Duration::from_secs(5), device.next()).await.unwrap().is_err(), "disconnected");
    assert!(timeout(Duration::from_secs(5), owner.next()).await.unwrap().is_err(), "has to come back for the new key");
}

#[tokio::test]
async fn a_deleted_accounts_connection_reaches_nobody_else() {
    let s = start().await;
    let (token, _) = s.session(signup("one@example.com", 2)).await;
    let (mut stale, _) = s.hello(&token, true).await;
    assert!(s.stored().windows(15).any(|w| w == b"one@example.com"));
    assert_eq!(ask(&mut stale, Msg::DeleteAccount { auth: vec![2; 32], code: None }).await, Msg::Ok);
    assert!(!s.stored().windows(15).any(|w| w == b"one@example.com"), "a deleted account's address is still in the files");
    let (token, _) = s.session(signup("two@example.com", 3)).await;
    let (mut other, _) = s.hello(&token, false).await;
    assert_eq!(code(ask(&mut stale, Msg::Put { slot: 7, record: vec![0; 40] }).await), Code::SignedOut);
    hears_nothing(&mut other).await;
}

#[tokio::test]
async fn strangers_cant_lock_an_owner_out_or_learn_who_has_an_account() {
    let s = start().await;
    let (token, me) = s.session(signup("owner@example.com", 1)).await;
    // The limit is on where guesses come from, whoever they're for.
    for i in 0..30 {
        let whose = if i % 2 == 0 { "owner@example.com" } else { "nobody@example.com" };
        assert_eq!(s.say(login(whose, 9)).await, Msg::Error { code: Code::Denied, text: "wrong email or password".into() });
    }
    let (one, two) = (s.say(login("owner@example.com", 9)).await, s.say(login("nobody@example.com", 9)).await);
    assert_eq!(one, two);
    // The owner's device can still do everything.
    let (mut cmd, _) = s.hello(&token, true).await;
    assert_eq!(rekey(&mut cmd, 1, None, Some(4), &[me]).await, Msg::Ok);
}

#[tokio::test]
async fn wrong_codes_are_counted_and_the_database_doesnt_have_their_key() {
    let s = start().await;
    let (token, me) = s.session(signup("owner@example.com", 1)).await;
    let secret = crypto::random::<20>().to_vec();
    let step = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 30;
    let (mut cmd, _) = s.hello(&token, true).await;
    let on = Msg::TwoFactor { auth: vec![1; 32], secret: secret.clone(), code: crypto::totp(&secret, step - 1) };
    assert_eq!(ask(&mut cmd, on).await, Msg::Ok);
    assert!(!s.stored().windows(20).any(|w| w == secret), "the two-factor key is in the database as it is");
    // It outlives a change of the password that seals it.
    assert_eq!(rekey(&mut cmd, 1, Some(crypto::totp(&secret, step)), Some(4), &[me]).await, Msg::Ok);

    let with = |code: String| Msg::Login { email: "owner@example.com".into(), auth: vec![4; 32], code: Some(code) };
    for _ in 0..10 {
        assert_eq!(code(s.say(with("nope".into())).await), Code::Denied);
    }
    assert_eq!(code(s.say(with(crypto::totp(&secret, step + 1))).await), Code::Other, "even the right one, after ten wrong ones");
}

#[tokio::test]
async fn a_new_password_ends_what_the_old_one_let_in_unseen() {
    let s = start().await;
    let (token_a, a) = s.session(signup("owner@example.com", 1)).await;
    let (token_b, b) = s.session(login("owner@example.com", 1)).await; // never came up, so no list has it
    let (token_c, c) = s.session(login("owner@example.com", 1)).await;
    let (mut unseen, _) = s.hello(&token_b, false).await;
    let (mut seen, _) = s.hello(&token_c, false).await;
    assert_eq!(ask(&mut seen, Msg::Put { slot: 3, record: vec![1; 40] }).await, Msg::Ok);
    let (mut cmd, listed) = s.hello(&token_a, true).await;
    assert!(listed.contains(&c) && !listed.contains(&b));
    assert_eq!(rekey(&mut cmd, 1, None, Some(4), &[a, c]).await, Msg::Ok);
    while unseen.next().await.is_ok() {} // disconnected
    assert_eq!(code(s.say(Msg::Hello { token: token_b, watch: true }).await), Code::SignedOut);
    s.hello(&token_c, true).await;
}

/// A connection from before the change has the old key, and what it seals with that nobody could read.
#[tokio::test]
async fn an_entry_under_the_old_key_doesnt_replace_a_new_one() {
    let s = start().await;
    let (token_a, a) = s.session(signup("owner@example.com", 1)).await;
    let (token_b, b) = s.session(login("owner@example.com", 1)).await;
    let ((mut cmd, _), (mut old, _)) = (s.hello(&token_a, true).await, s.hello(&token_b, true).await);
    assert_eq!(ask(&mut old, Msg::Put { slot: 3, record: vec![1; 40] }).await, Msg::Ok);
    assert_eq!(rekey(&mut cmd, 1, None, None, &[a, b]).await, Msg::Ok);
    assert_eq!(code(ask(&mut old, Msg::Put { slot: 3, record: vec![2; 40] }).await), Code::Other);
    let (mut new, _) = s.hello(&token_b, true).await;
    assert_eq!(ask(&mut new, Msg::Put { slot: 3, record: vec![3; 40] }).await, Msg::Ok);
}

/// The change was started before the second factor was there, and would take it off again.
#[tokio::test]
async fn a_new_password_doesnt_undo_a_second_factor() {
    let s = start().await;
    let (token, me) = s.session(signup("owner@example.com", 1)).await;
    let ((mut cmd, _), (mut other, _)) = (s.hello(&token, true).await, s.hello(&token, true).await);
    let Msg::Vault { sealed: was } = ask(&mut cmd, Msg::Unlock { auth: vec![1; 32], code: None }).await else { panic!() };
    let secret = crypto::random::<20>().to_vec();
    let step = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 30;
    let on = Msg::TwoFactor { auth: vec![1; 32], secret: secret.clone(), code: crypto::totp(&secret, step) };
    assert_eq!(ask(&mut other, on).await, Msg::Ok);
    let devices = vec![Kept { id: me, record: vec![5; 40], key: vec![6; 40] }];
    let change = Msg::Rekey { was, sealed: vec![1; 60], auth: vec![4; 32], devices };
    assert_eq!(code(ask(&mut cmd, change.clone()).await), Code::Other);
    assert_eq!(code(ask(&mut cmd, change).await), Code::Denied, "each one takes the password again");
    assert_eq!(code(s.say(login("owner@example.com", 1)).await), Code::NeedCode);
}

#[tokio::test]
async fn a_private_server_stays_its_owners() {
    let s = start_with(false).await;
    let (token, _) = s.session(signup("owner@example.com", 1)).await;
    let (mut cmd, _) = s.hello(&token, true).await;
    assert_eq!(ask(&mut cmd, Msg::DeleteAccount { auth: vec![1; 32], code: None }).await, Msg::Ok);
    assert_eq!(code(s.say(signup("stranger@example.com", 2)).await), Code::Other);
}

/// Connections that stop reading are ended, and what waited for them is freed.
#[tokio::test]
async fn a_connection_that_doesnt_read_is_ended() {
    let s = start().await;
    let (token_a, a) = s.session(signup("owner@example.com", 1)).await;
    let (token_b, b) = s.session(login("owner@example.com", 1)).await;
    let (mut from, _) = s.hello(&token_b, false).await;
    assert_eq!(ask(&mut from, Msg::Put { slot: 2, record: vec![1; 40] }).await, Msg::Ok);
    let (stuck, _) = s.hello(&token_a, false).await;
    for _ in 0..3000 {
        proto::write(&mut from.w, &Frame::Packet(a, vec![0xAB; 4096])).await.unwrap();
    }
    assert_eq!(ask(&mut from, Msg::Put { slot: 2, record: vec![1; 40] }).await, Msg::Ok);
    tokio::time::sleep(Duration::from_secs(24)).await;
    // The server ended it, which shows once everything on its way has been read.
    let Link { mut r, .. } = stuck;
    let end = async { while proto::read(&mut r).await.is_ok() {} };
    timeout(Duration::from_secs(5), end).await.expect("ended by the server");
    let (_again, listed) = s.hello(&token_a, false).await;
    assert_eq!(listed, [b]);
}

#[tokio::test]
async fn a_database_of_the_first_version_still_works() {
    let dir = folder();
    let old = "PRAGMA journal_mode = WAL;
        CREATE TABLE accounts (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, salt BLOB NOT NULL, auth BLOB NOT NULL,
          sealed BLOB NOT NULL, totp BLOB, totp_step INTEGER NOT NULL DEFAULT 0) STRICT;
        CREATE TABLE devices (id INTEGER PRIMARY KEY, account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
          token BLOB NOT NULL UNIQUE, slot INTEGER, record BLOB, UNIQUE (account, slot)) STRICT;";
    let crashed = rusqlite::Connection::open(dir.join("server.db")).unwrap(); // still open, so its log stays, as after a crash
    crashed.execute_batch(old).unwrap();
    let srv = start_in(dir, true).await;
    assert_eq!(std::fs::metadata(srv.dir.join("server.db-wal")).unwrap().len(), 0, "what was deleted before a crash is still in the log");
    drop(crashed);
    let (token, _) = srv.session(signup("a@example.com", 1)).await;
    srv.hello(&token, false).await;
}
