//! A real server and real devices in one process. Their network interfaces are socket pairs, so no test needs root
//! (only on Windows, where the state files are an administrator's);
//! tests/e2e.sh covers the interface, NAT and exits in containers.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;
#[cfg(unix)]
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    net::SocketAddrV4,
    os::fd::IntoRawFd,
    sync::Mutex,
};

use riftdoor::crypto::{self, NewKey, PasswordKeys, Vault};
use riftdoor::link::connect;
use riftdoor::mail::Mail;
use riftdoor::proto::{self, Code, Frame, Kept, Msg, Record};
use riftdoor::state::{self, State, Status};
use riftdoor::{account, node, server, tun::Tun};
#[cfg(unix)]
use riftdoor::{dns, phone};
#[cfg(unix)]
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

struct Net {
    url: String,
    dir: PathBuf,
}

impl Net {
    async fn start(open: bool) -> Net {
        Net::start_with(open, None).await
    }

    async fn start_with(open_signup: bool, mail: Option<Mail>) -> Net {
        let dir = std::env::temp_dir().join(format!("riftdoor-test-{:016x}", u64::from_be_bytes(crypto::random())));
        std::fs::create_dir_all(&dir).unwrap();
        let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let db = dir.join("server.db").to_str().unwrap().into();
        let config = server::Config { db, http: local, udp: local, public_udp: None, open_signup, trust_proxy: false, mail };
        let s = server::start(config).await.unwrap();
        Net { url: format!("http://{}", s.http), dir }
    }

    async fn say(&self, m: Msg) -> Msg {
        let mut link = connect(&self.url, &mut Vec::new()).await.unwrap();
        link.send(m).await.unwrap();
        link.next().await.unwrap()
    }

    /// As a signed-in command.
    async fn ask(&self, s: &State, m: Msg) -> Msg {
        self.ask_all(s, vec![m]).await.1.pop().unwrap()
    }

    /// What the server says first, and its answers.
    async fn ask_all(&self, s: &State, all: Vec<Msg>) -> (Vec<Msg>, Vec<Msg>) {
        let mut link = connect(&self.url, &mut Vec::new()).await.unwrap();
        link.send(Msg::Hello { token: s.token.clone(), watch: true }).await.unwrap();
        let (mut list, mut answers) = (Vec::new(), Vec::new());
        while !matches!(list.last(), Some(Msg::Ready { .. })) {
            list.push(link.next().await.unwrap());
        }
        for m in all {
            link.send(m).await.unwrap();
            answers.push(link.next().await.unwrap());
        }
        (list, answers)
    }

    /// `riftdoor remove`, as run on `d`. Gives the vault before, and the names of who got a new key and who couldn't.
    async fn remove(&self, d: &mut Device, gone: &str) -> (Vault, Vec<String>, Vec<String>) {
        let (list, answers) = self.ask_all(&d.state, vec![unlock()]).await;
        let [Msg::Vault { sealed: was }] = &answers[..] else { panic!("{answers:?}") };
        let vault = Vault::open(&keys().wrap, was).unwrap();
        d.state = state::load(&d.dir).unwrap();
        let slot = slot(d);
        let change = node::change_network_key(&mut d.state, slot, &vault, &list, Some(gone)).unwrap();
        d.save();
        let rekey = Msg::Rekey { was: was.clone(), sealed: change.vault.seal(&keys().wrap), auth: vec![], devices: change.devices };
        assert_eq!(self.ask_all(&d.state, vec![unlock(), rekey]).await.1[1], Msg::Ok);
        state::write(&d.dir, state::NEW_KEY, &change.own, 0o600).unwrap();
        (vault, change.kept, change.lost)
    }

    fn device(&self, name: &str, session: Msg, vault: &Vault) -> Device {
        let Msg::Session { token, id, .. } = session else { panic!("{session:?}") };
        let state = node::new_state(self.url.clone(), "me@example.com".into(), id, token, vault, name.into());
        let mut d = Device { dir: self.dir.join(name), state, nic: None, task: None };
        d.save();
        d.start();
        d
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// An interface: our end and Riftdoor's.
fn pair() -> [std::net::UdpSocket; 2] {
    let [ours, theirs] = [(); 2].map(|()| std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
    ours.connect(theirs.local_addr().unwrap()).unwrap();
    theirs.connect(ours.local_addr().unwrap()).unwrap();
    ours.set_nonblocking(true).unwrap();
    [ours, theirs]
}

struct Device {
    dir: PathBuf,
    state: State,
    nic: Option<UdpSocket>,
    task: Option<JoinHandle<()>>,
}

impl Device {
    fn save(&self) {
        state::save(&self.dir, &self.state).unwrap();
    }

    fn start(&mut self) {
        let [ours, theirs] = pair();
        self.nic = Some(UdpSocket::from_std(ours).unwrap());
        #[cfg(unix)]
        let tun = Tun::from_fd(theirs.into(), None).unwrap();
        #[cfg(windows)]
        let tun = {
            theirs.set_nonblocking(true).unwrap();
            Tun::from_socket(UdpSocket::from_std(theirs).unwrap())
        };
        let dir = self.dir.clone();
        self.task = Some(tokio::spawn(async move {
            let _ = node::run(dir, tun, std::future::pending()).await;
        }));
    }

    /// Dies without a goodbye.
    async fn crash(&mut self) {
        let t = self.task.take().unwrap();
        t.abort();
        let _ = t.await;
        let _ = std::fs::remove_file(self.dir.join("status.json")); // or `until` would believe it
    }

    fn status(&self) -> Status {
        std::fs::read(self.dir.join("status.json")).ok().and_then(|s| serde_json::from_slice(&s).ok()).unwrap_or_default()
    }

    async fn until(&self, what: &str, f: impl Fn(&Status) -> bool) -> Status {
        for _ in 0..200 {
            let s = self.status();
            if f(&s) {
                return s;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: never {what}: {:?}", self.state.name, self.status());
    }

    fn key(&self) -> crypto::Key {
        let key = <crypto::Key>::try_from(&self.state.key[..]).unwrap();
        x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(key)).to_bytes()
    }

    fn ip(&self) -> Ipv4Addr {
        self.status().ip.unwrap()
    }

    async fn send(&self, src: Ipv4Addr, dst: Ipv4Addr, body: &[u8]) {
        let len = (20 + body.len()) as u16;
        let mut p = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 253, 0, 0];
        p[2..4].copy_from_slice(&len.to_be_bytes());
        p.extend(src.octets());
        p.extend(dst.octets());
        p.extend(body);
        self.nic.as_ref().unwrap().send(&p).await.unwrap();
    }

    async fn receive(&self, within: Duration) -> Option<(Ipv4Addr, Vec<u8>)> {
        let mut buf = [0; 2048];
        let n = timeout(within, self.nic.as_ref().unwrap().recv(&mut buf)).await.ok()?.unwrap();
        Some((<[u8; 4]>::try_from(&buf[12..16]).unwrap().into(), buf[20..n].to_vec()))
    }

    /// Sends until the other end has it, as anything above IP would.
    async fn reaches(&self, to: &Device) {
        for i in 0..40u8 {
            self.send(self.ip(), to.ip(), &[i; 100]).await;
            if let Some((src, body)) = to.receive(Duration::from_millis(500)).await {
                assert_eq!((src, body.len()), (self.ip(), 100));
                while to.receive(Duration::from_millis(50)).await.is_some() {}
                return;
            }
        }
        panic!("{} never reached {}: {:?}", self.state.name, to.state.name, self.status());
    }
}

const EMAIL: &str = "me@example.com";

fn keys() -> PasswordKeys {
    // Argon2 itself is tested in crypto.rs; its cost isn't needed here.
    PasswordKeys { auth: [1; 32], wrap: [2; 32] }
}

fn signup(sealed: Vec<u8>) -> Msg {
    Msg::Signup { email: EMAIL.into(), auth: keys().auth.into(), sealed, code: None }
}

fn login(auth: &[u8], code: Option<String>) -> Msg {
    Msg::Login { email: EMAIL.into(), auth: auth.into(), code }
}

fn unlock() -> Msg {
    Msg::Unlock { auth: keys().auth.into(), code: None }
}

fn slot(d: &Device) -> u16 {
    state::memory(&d.dir).slot.unwrap_or_default()
}

async fn log_in(net: &Net, name: &str) -> Device {
    let session = net.say(login(&keys().auth, None)).await;
    let Msg::Session { sealed, .. } = &session else { panic!("{session:?}") };
    let vault = Vault::open(&keys().wrap, sealed).expect("a new device learns the network key");
    net.device(name, session, &vault)
}

async fn three(net: &Net) -> (Device, Device, Device) {
    let vault = Vault::default();
    let a = net.device("a", net.say(signup(vault.seal(&keys().wrap))).await, &vault);
    let (b, c) = (log_in(net, "b").await, log_in(net, "c").await);
    for d in [&a, &b, &c] {
        d.until("saw the others", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    }
    (a, b, c)
}

#[tokio::test]
async fn devices_reach_each_other_and_go_direct() {
    let net = Net::start(false).await;
    let (mut a, mut b, c) = three(&net).await;
    assert_eq!(std::collections::HashSet::from([a.ip(), b.ip(), c.ip()]).len(), 3);
    a.reaches(&b).await;
    b.reaches(&a).await;
    c.reaches(&a).await;
    let direct = |s: &Status| s.devices.iter().any(|d| d.name == "b" && d.path.starts_with("direct"));
    a.until("went direct to b", direct).await;
    a.reaches(&b).await;

    // A packet can't claim to be from another device, nor use a device as an exit that isn't one.
    a.send(c.ip(), b.ip(), b"forged").await;
    a.send(a.ip(), Ipv4Addr::new(1, 1, 1, 1), b"out").await;
    assert_eq!(b.receive(Duration::from_secs(1)).await, None);

    // Either end may die and come back with the same address, whichever makes the offers.
    for _ in 0..2 {
        let was = b.ip();
        b.crash().await;
        a.until("saw it leave", |s| s.devices.iter().any(|d| !d.online)).await;
        b.start();
        a.until("saw it return", |s| s.devices.iter().all(|d| d.online)).await;
        b.until("got its address back", |s| s.ip == Some(was)).await;
        timeout(Duration::from_secs(5), a.reaches(&b)).await.expect("the tunnel is back within seconds");
        std::mem::swap(&mut a, &mut b);
    }
}

#[tokio::test]
async fn an_exit_carries_internet_traffic_for_its_own_network_only() {
    let net = Net::start(false).await;
    let (mut a, mut b, mut c) = three(&net).await;
    let out = Ipv4Addr::new(1, 1, 1, 1);
    b.state.offer_exit = true;
    b.save();
    a.until("was offered an exit", |s| s.devices.iter().any(|d| d.exit)).await;
    a.state.exit = Some(b.key());
    a.save();
    a.until("used it", |s| s.devices.iter().any(|d| d.using_exit)).await;
    let mut got = None;
    for _ in 0..20 {
        a.send(a.ip(), out, b"out").await;
        got = b.receive(Duration::from_millis(500)).await;
        if got.is_some() {
            break;
        }
    }
    assert_eq!(got, Some((a.ip(), b"out".to_vec())));
    while b.receive(Duration::from_millis(100)).await.is_some() {}
    let mut got = None;
    for _ in 0..20 {
        b.send(out, a.ip(), b"back").await;
        got = a.receive(Duration::from_millis(500)).await;
        if got.is_some() {
            break;
        }
    }
    assert_eq!(got, Some((out, b"back".to_vec())));
    while a.receive(Duration::from_millis(100)).await.is_some() {}
    // The exit may answer for the internet, but not for another device.
    b.send(Ipv4Addr::new(10, 213, 9, 9), a.ip(), b"forged").await;
    assert_eq!(a.receive(Duration::from_secs(1)).await, None);
    // It leads to the internet, not to what is near it.
    a.send(a.ip(), Ipv4Addr::new(169, 254, 169, 254), b"secrets?").await;
    a.send(a.ip(), Ipv4Addr::new(192, 168, 1, 1), b"router?").await;
    assert_eq!(b.receive(Duration::from_secs(1)).await, None);
    // The exit stays the same device when the network key changes.
    net.remove(&mut b, "c").await;
    a.until("lost c", |s| s.connected && s.devices.len() == 1 && s.devices[0].using_exit).await;
    for _ in 0..20 {
        a.send(a.ip(), out, b"again").await;
        got = b.receive(Duration::from_millis(500)).await;
        if got.is_some() {
            break;
        }
    }
    assert_eq!(got, Some((a.ip(), b"again".to_vec())));
    c.crash().await;
    // Nobody else can turn an exit off, not even by signing the device out.
    net.remove(&mut b, "a").await;
    a.until("was signed out", |s| s.note.contains("removed")).await;
    a.until("still held traffic back", |s| s.exit_problem.contains("blocked")).await;
}

#[tokio::test]
async fn an_address_and_a_key_belong_to_one_device() {
    let net = Net::start(false).await;
    let (a, b, _c) = three(&net).await;
    // Two devices of one account, as a dishonest server could arrange them: the second one has b's key.
    let Msg::Session { token, id, .. } = net.say(login(&keys().auth, None)).await else { panic!() };
    let state = State { id, token, name: "b".into(), ..b.state.clone() };
    let mut twin = Device { dir: net.dir.join("twin"), state, nic: None, task: None };
    twin.save();
    twin.start();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(a.status().devices.iter().map(|d| d.id).filter(|i| *i == id || *i == b.state.id).collect::<Vec<_>>(), [b.state.id]);
    // An address is kept over restarts, whatever the server says.
    assert_eq!(state::memory(&b.dir).slot.map(riftdoor::tun::ip), b.status().ip);

    // A device that takes another's name gets neither that name nor the other's traffic.
    let mut d = log_in(&net, "d").await;
    a.until("saw d", |s| s.devices.iter().any(|d| d.name == "d")).await;
    d.state.name = "b".into();
    d.save();
    a.until("told the two apart", |s| s.devices.iter().filter(|d| d.name.starts_with("b--")).count() == 2).await;
    // Nor is either of them removed in its place.
    let (list, _) = net.ask_all(&a.state, vec![unlock()]).await;
    let Msg::Session { sealed, .. } = net.say(login(&keys().auth, None)).await else { panic!() };
    let (vault, mut s) = (Vault::open(&keys().wrap, &sealed).unwrap(), a.state.clone());
    let refused = node::change_network_key(&mut s, slot(&a), &vault, &list, Some("b")).err().unwrap().to_string();
    assert!(refused.contains("no one other device called b"), "{refused}");
    let change = node::change_network_key(&mut s, slot(&a), &vault, &list, Some(&d.ip().to_string())).unwrap();
    assert!(change.devices.iter().any(|x| x.id == b.state.id) && !change.devices.iter().any(|x| x.id == d.state.id));
    // The twin can't prove that it's b, and goes by its id without anything to force.
    let change = node::change_network_key(&mut s, slot(&a), &vault, &list, Some(&id.to_string())).unwrap();
    assert!(change.lost.is_empty() && !change.devices.iter().any(|x| x.id == id), "{:?}", change.lost);
}

#[tokio::test]
async fn removed_devices_are_out() {
    let net = Net::start(false).await;
    let (a, b, mut c) = three(&net).await;
    a.reaches(&b).await;
    net.remove(&mut c, "b").await;
    a.until("forgot b", |s| s.devices.len() == 1).await;
    b.until("knew it was removed", |s| s.note.contains("removed") && s.devices.is_empty()).await;
    b.send(b.ip(), a.ip(), b"still here?").await;
    assert_eq!(a.receive(Duration::from_secs(1)).await, None);
    a.reaches(&c).await;
}

#[tokio::test]
async fn removing_a_device_changes_the_network_key() {
    let net = Net::start(false).await;
    let (mut a, _b, mut c) = three(&net).await;
    let mut away = log_in(&net, "away").await;
    a.until("saw all of them", |s| s.devices.len() == 3 && s.devices.iter().all(|d| d.online)).await;
    let network = |d: &Device| state::load(&d.dir).unwrap().network;
    let next = async |d: &Device, was: &[u8]| {
        d.until("got a new network key", |_| network(d) != was).await;
        network(d)
    };
    away.until("had an address", |s| s.ip.is_some()).await;
    let (first, address) = (network(&a), away.ip());
    away.crash().await;

    // Two changes while a device is away. The list still shows it, and it comes back at once with the latest key.
    let (old, kept, lost) = net.remove(&mut c, "b.rift").await;
    assert_eq!((&old.network[..], kept.len(), lost.len()), (&first[..], 2, 0));
    assert!(kept.contains(&"a".into()) && kept.contains(&"away".into()));
    let second = next(&a, &first).await;
    a.until("lost b", |s| s.connected && s.devices.len() == 2 && s.devices.iter().any(|d| d.ip == address && !d.online)).await;
    let _extra = log_in(&net, "extra").await;
    c.until("saw the extra one", |s| s.devices.len() == 3).await;
    net.remove(&mut c, "extra").await;
    let third = next(&a, &second).await;
    a.until("lost the extra one", |s| s.connected && s.devices.len() == 2).await;
    assert_eq!(network(&away), first);
    away.start();
    away.until("came back", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    assert_eq!(network(&away), third);
    away.reaches(&a).await;
    c.reaches(&away).await;
    let earlier = std::fs::read(away.dir.join(state::NEW_KEY)).unwrap();

    // One that can't be written counts all the same, and is written as soon as it can be.
    let file = away.dir.join(state::NEW_KEY);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    let _more = log_in(&net, "more").await;
    c.until("saw one more", |s| s.devices.len() == 3).await;
    net.remove(&mut c, "more").await;
    let third = next(&a, &third).await;
    away.until("moved on", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    away.reaches(&a).await;
    std::fs::remove_dir_all(&file).unwrap();
    assert_eq!(next(&away, &network(&away)).await, third);

    // The key outlives a restart and a command that saves what it read before the change.
    a.crash().await;
    a.save();
    assert_eq!((&a.state.network, network(&a)), (&first, third.clone()));
    a.start();
    a.until("came back too", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    a.reaches(&c).await;

    // The removed device with a dishonest server, which lets it back in: everyone ignores it.
    let session = net.say(login(&keys().auth, None)).await;
    let back = net.device("back", session, &old);
    back.until("was let in", |s| s.connected && s.ip.is_some()).await;
    sleep(Duration::from_secs(3)).await;
    assert_eq!((a.status().devices.len(), back.status().devices.len()), (2, 0));

    // Nor does a running device take a key it had before, or one made without knowing of its own.
    let key = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(<crypto::Key>::try_from(&away.state.key[..]).unwrap()));
    let fork = old.next().seal_to(away.state.id, key.as_bytes());
    assert!(NewKey::open(&away.state.change_key, &fork).unwrap().replaces(&first));
    let db = rusqlite::Connection::open(net.dir.join("server.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    for sealed in [earlier, fork] {
        away.crash().await;
        assert_eq!(db.execute("UPDATE devices SET new_key = ? WHERE id = ?", rusqlite::params![sealed, away.state.id as i64]).unwrap(), 1);
        away.start();
        away.until("refused it", |s| s.connected && s.note.contains("can't move on to")).await;
        assert_eq!(network(&away), third);
        a.reaches(&away).await;
    }

    // Nor does an old vault from the server make a device give its next key away.
    let mut s = state::load(&c.dir).unwrap();
    assert!(node::change_network_key(&mut s, 0, &old, &[], None).is_err());
}

#[tokio::test]
async fn devices_from_before_change_keys_sign_in_again() {
    let net = Net::start(false).await;
    let network = crypto::random::<32>();
    let session = net.say(signup(crypto::seal(&keys().wrap, b"network", &network))).await; // as 0.1.0 did
    let Msg::Session { sealed, .. } = &session else { panic!("{session:?}") };
    let vault = Vault::open(&keys().wrap, sealed).unwrap();
    let legacy = |d: &mut Device| {
        (d.state.change_key, d.state.member) = (vec![], vec![]);
        d.save();
    };
    let mut a = net.device("a", session, &vault);
    let (mut b, _gone) = (log_in(&net, "b").await, log_in(&net, "gone").await);
    legacy(&mut a);
    legacy(&mut b);
    a.until("saw the others", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    sleep(Duration::from_secs(2)).await; // for b to have told the server
    let (_, kept, mut lost) = net.remove(&mut a, "gone").await;
    lost.sort();
    assert_eq!((kept.len(), &lost[..]), (0, &["b".to_string(), "gone".into()][..]));
    b.until("was signed out", |s| s.note.contains("sign in again")).await;

    // From then on it's like any other account.
    let (c, _d) = (log_in(&net, "c").await, log_in(&net, "d").await);
    a.until("saw c and d", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    assert_eq!(net.remove(&mut a, "d").await.1, ["c"]);
    a.until("kept c", |s| s.connected && s.devices.len() == 1).await;
    a.reaches(&c).await;
}

/// Two stolen devices and a dishonest server, against the entries that a removal goes by.
#[test]
fn only_devices_that_prove_themselves_get_the_next_key() {
    let first = Vault::default();
    let make = |id, name: &str| node::new_state("".into(), EMAIL.into(), id, vec![], &first, name.into());
    let (mut me, phone, laptop, nas) = (make(1, "me"), make(2, "phone"), make(3, "laptop"), make(4, "nas"));
    let entry = |network: &crypto::Key, s: &State, name: &str, proof_name: &str| {
        let key = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(<crypto::Key>::try_from(&s.key[..]).unwrap()));
        let mut r = Record { name: proof_name.into(), key: key.as_bytes().to_vec(), exit: false, proof: vec![] };
        r.proof = r.proof(&s.member, s.id, s.id as u16);
        r.name = name.into();
        let record = crypto::seal(network, &proto::record_aad(s.id, s.id as u16), &serde_json::to_vec(&r).unwrap());
        Msg::Peer { id: s.id, slot: s.id as u16, record, online: true }
    };
    let honest = |s: &State| entry(&first.network, s, &s.name, &s.name);

    let list = [honest(&phone), honest(&laptop), honest(&nas)];
    let change = node::change_network_key(&mut me, 1, &first, &list, Some("phone")).unwrap();
    assert_eq!((&change.kept[..], change.lost.len()), (&["laptop".to_string(), "nas".into()][..], 0));
    assert!(!change.devices.iter().any(|d| d.id == phone.id));

    // A name is the device's own: swapping two of them shows, whichever is to be removed.
    let swapped = [entry(&first.network, &phone, "nas", "nas"), honest(&laptop), entry(&first.network, &nas, "phone", "nas")];
    let fooled = node::change_network_key(&mut me, 1, &first, &swapped, Some("phone")).unwrap();
    assert_eq!(fooled.lost, ["phone"], "the nas under a name it didn't choose");

    // The stolen laptop learns the next network key and seals the phone's old entry with it. That doesn't bring it back.
    let laptop_key = change.devices.iter().find(|d| d.id == laptop.id).unwrap();
    let new = NewKey::open(&laptop.change_key, &laptop_key.key).unwrap();
    assert!(change.devices.iter().all(|d| NewKey::open(&phone.change_key, &d.key).is_none()));
    me.network = new.network.into();
    let kept = |s: &State| {
        let record = change.devices.iter().find(|d| d.id == s.id).unwrap().record.clone();
        Msg::Peer { id: s.id, slot: s.id as u16, record, online: false }
    };
    for name in ["phone", "nas"] {
        for s in [phone.clone(), State { member: new.member.into(), ..phone.clone() }] {
            let list = [entry(&new.network, &s, name, name), kept(&laptop), kept(&nas)];
            let next = node::change_network_key(&mut me, 1, &change.vault, &list, Some("laptop")).unwrap();
            assert_eq!((next.kept.len(), next.lost.len(), next.devices.len()), (1, 1, 2), "me and the nas stay");
            assert!(!next.devices.iter().any(|d| d.id == phone.id));
        }
    }

    // However often the key changes, what a device keeps on disk is the latest.
    let dir = std::env::temp_dir().join(format!("riftdoor-test-{:016x}", u64::from_be_bytes(crypto::random())));
    state::save(&dir, &nas).unwrap();
    let (mut vault, nas_key) = (first.next(), &change.devices.iter().find(|d| d.id == nas.id).unwrap().key);
    assert!(NewKey::open(&nas.change_key, nas_key).is_some());
    let Msg::Peer { record, .. } = honest(&nas) else { panic!() };
    let record: Record = serde_json::from_slice(&crypto::open(&first.network, &proto::record_aad(4, 4), &record).unwrap()).unwrap();
    for _ in 0..40 {
        vault = vault.next();
        state::write(&dir, state::NEW_KEY, &vault.seal_to(nas.id, &record.key), 0o600).unwrap();
    }
    assert_eq!(state::load(&dir).unwrap().network, vault.network);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn devices_the_server_makes_up_are_ignored() {
    let net = Net::start(false).await;
    let (a, ..) = three(&net).await;
    // It signs in with the password's hash, as the server could, but doesn't know the network key.
    let _fake = net.device("fake", net.say(login(&keys().auth, None)).await, &Vault::default());
    sleep(Duration::from_secs(3)).await;
    assert_eq!(a.status().devices.len(), 2);
}

#[tokio::test]
async fn a_slow_device_stays_connected() {
    let net = Net::start(false).await;
    let (mut links, mut ids) = (Vec::new(), Vec::new());
    for m in [signup(vec![1; 72]), login(&keys().auth, None)] {
        let Msg::Session { token, id, .. } = net.say(m).await else { panic!() };
        let mut link = connect(&net.url, &mut Vec::new()).await.unwrap();
        link.send(Msg::Hello { token, watch: false }).await.unwrap();
        while !matches!(link.next().await.unwrap(), Msg::Ready { .. }) {}
        links.push(link);
        ids.push(id);
    }
    // Far more than its queue and the system hold, unread, and then a keepalive.
    for _ in 0..8000 {
        proto::write(&mut links[0].w, &Frame::Packet(ids[1], vec![4; 4000])).await.unwrap();
    }
    links[1].send(Msg::Ok).await.unwrap();
    sleep(Duration::from_millis(500)).await;
    while timeout(Duration::from_secs(1), proto::read(&mut links[1].r)).await.is_ok_and(|f| f.is_ok()) {}
    links[1].send(Msg::Ok).await.unwrap();
    assert_eq!(links[1].next().await.unwrap(), Msg::Ok);
}

fn refused(m: Msg) -> Code {
    match m {
        Msg::Error { code, .. } => code,
        m => panic!("expected a refusal: {m:?}"),
    }
}

#[tokio::test]
async fn accounts() {
    let net = Net::start(false).await;
    let s = net.say(signup(vec![1; 72])).await;
    let Msg::Session { token, id, .. } = s else { panic!("{s:?}") };
    let me = node::new_state(net.url.clone(), EMAIL.into(), id, token, &Vault::default(), "a".into());
    assert_eq!(refused(net.say(signup(vec![1; 72])).await), Code::Other, "one account on a private server");
    assert_eq!(refused(net.say(login(&[9; 32], None)).await), Code::Denied);
    assert_eq!(refused(net.say(Msg::Hello { token: vec![7; 32], watch: true }).await), Code::SignedOut);

    // Two-factor: needs a code from the key to turn on, then one at each login, each only once.
    let (auth, secret) = (keys().auth.to_vec(), crypto::random::<20>().to_vec());
    let step = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 30;
    let on = |code| Msg::TwoFactor { auth: auth.clone(), secret: secret.clone(), code };
    assert_eq!(refused(net.ask(&me, on("nope".into())).await), Code::Denied);
    assert_eq!(net.ask(&me, on(crypto::totp(&secret, step() - 1))).await, Msg::Ok);
    assert_eq!(refused(net.say(login(&auth, None)).await), Code::NeedCode);
    assert_eq!(refused(net.say(login(&auth, Some(crypto::totp(&secret, step() - 1)))).await), Code::Denied, "used");
    let code = Some(crypto::totp(&secret, step()));
    assert!(matches!(net.say(login(&auth, code.clone())).await, Msg::Session { .. }));
    assert_eq!(refused(net.say(login(&auth, code)).await), Code::Denied, "used");

    let off = Msg::TwoFactor { auth: auth.clone(), secret: vec![], code: crypto::totp(&secret, step() + 1) };
    assert_eq!(net.ask(&me, off).await, Msg::Ok);

    // A new network key takes the password, and the vault it was made from. Devices it leaves out are signed out.
    let Msg::Session { token, id, .. } = net.say(login(&auth, None)).await else { panic!() };
    let other = node::new_state(net.url.clone(), EMAIL.into(), id, token, &Vault::default(), "b".into());
    assert_eq!(refused(net.ask(&me, Msg::Remove { id: other.id }).await), Code::Other, "0.1.0 could");
    let rekey = |was| {
        let devices = vec![Kept { id: me.id, record: vec![7; 9], key: vec![8; 9] }, Kept { id: 1, record: vec![], key: vec![] }];
        Msg::Rekey { was, sealed: vec![6; 72], auth: vec![5; 32], devices }
    };
    assert_eq!(refused(net.ask(&me, rekey(vec![1; 72])).await), Code::Denied);
    let wrong = Msg::Unlock { auth: vec![9; 32], code: None };
    let (_, answers) = net.ask_all(&me, vec![wrong, rekey(vec![1; 72]), unlock(), rekey(vec![2; 72])]).await;
    assert_eq!(answers[2], Msg::Vault { sealed: vec![1; 72] });
    assert_eq!([0, 1, 3].map(|i| refused(answers[i].clone())), [Code::Denied, Code::Denied, Code::Other]);
    assert!(matches!(net.ask_all(&other, vec![]).await.0[..], [Msg::Ready { .. }]), "still signed in");
    // Only the password makes room for a large request, and even that has an end.
    let many =
        || Msg::Rekey { was: vec![1; 72], sealed: vec![], auth: vec![], devices: vec![Kept { id: 1, record: vec![0; 9], key: vec![0; 9] }; 1001] };
    assert_eq!(refused(net.ask_all(&me, vec![unlock(), many()]).await.1[1].clone()), Code::Other);
    let mut link = connect(&net.url, &mut Vec::new()).await.unwrap();
    link.send(Msg::Hello { token: me.token.clone(), watch: true }).await.unwrap();
    while !matches!(link.next().await.unwrap(), Msg::Ready { .. }) {}
    let _ = link.send(many()).await; // the server may hang up before all of it is sent
    assert!(link.next().await.is_err());

    assert_eq!(net.ask_all(&me, vec![unlock(), rekey(vec![1; 72])]).await.1[1], Msg::Ok);
    assert_eq!(net.ask_all(&me, vec![]).await.0[0], Msg::NewKey { sealed: vec![8; 9] });
    assert_eq!(refused(net.say(Msg::Hello { token: other.token, watch: true }).await), Code::SignedOut);

    // A command that was connected while its device was removed can't go on.
    let Msg::Session { token, id, .. } = net.say(login(&[5; 32], None)).await else { panic!() };
    let mut link = connect(&net.url, &mut Vec::new()).await.unwrap();
    link.send(Msg::Hello { token, watch: true }).await.unwrap();
    while !matches!(link.next().await.unwrap(), Msg::Ready { .. }) {}
    link.send(Msg::Remove { id }).await.unwrap();
    assert_eq!(link.next().await.unwrap(), Msg::Ok);
    link.send(Msg::Put { slot: 9, record: vec![1] }).await.unwrap();
    assert_eq!(refused(link.next().await.unwrap()), Code::SignedOut);

    assert_eq!(refused(net.say(login(&auth, None)).await), Code::Denied);
    assert!(matches!(net.say(login(&[5; 32], None)).await, Msg::Session { sealed, .. } if sealed == [6; 72]));

    assert_eq!(refused(net.ask(&me, Msg::DeleteAccount { auth, code: None }).await), Code::Denied);
    assert_eq!(net.ask(&me, Msg::DeleteAccount { auth: vec![5; 32], code: None }).await, Msg::Ok);
    assert_eq!(refused(net.say(login(&[5; 32], None)).await), Code::Denied);
    assert_eq!(refused(net.say(Msg::Hello { token: me.token, watch: true }).await), Code::SignedOut);
}

/// A phone's app: what it would do in Swift or Kotlin, through the same C functions.
#[cfg(unix)]
struct App {
    dir: std::ffi::CString,
    running: *mut phone::Phone,
    seen: Box<Mutex<Seen>>,
}

/// What Riftdoor asked of the phone's system.
#[cfg(unix)]
#[derive(Default)]
struct Seen {
    settings: Vec<Value>,
    nic: Option<std::net::UdpSocket>,
    stopped: Option<String>,
    refuse: bool,
}

#[cfg(unix)]
unsafe fn seen<'a>(context: *mut c_void, text: *const c_char) -> (std::sync::MutexGuard<'a, Seen>, String) {
    unsafe { ((*context.cast::<Mutex<Seen>>()).lock().unwrap(), CStr::from_ptr(text).to_str().unwrap().into()) }
}

#[cfg(unix)]
extern "C" fn configure(context: *mut c_void, settings: *const c_char) -> c_int {
    let (mut s, settings) = unsafe { seen(context, settings) };
    let [ours, theirs] = pair();
    s.settings.push(serde_json::from_str(&settings).unwrap());
    s.nic = Some(ours);
    if s.refuse { -1 } else { theirs.into_raw_fd() }
}

#[cfg(unix)]
extern "C" fn stopped(context: *mut c_void, why: *const c_char) {
    let (mut s, why) = unsafe { seen(context, why) };
    s.stopped = Some(why);
}

#[cfg(unix)]
impl App {
    fn new(dir: &std::path::Path) -> App {
        let dir = std::ffi::CString::new(dir.to_str().unwrap()).unwrap();
        App { dir, running: std::ptr::null_mut(), seen: Box::default() }
    }

    async fn call(&self, command: Value) -> Value {
        let (dir, command) = (self.dir.clone(), std::ffi::CString::new(command.to_string()).unwrap());
        let call = move || unsafe {
            let answer = phone::riftdoor_call(dir.as_ptr(), command.as_ptr());
            let v = serde_json::from_slice(CStr::from_ptr(answer).to_bytes()).unwrap();
            phone::riftdoor_free(answer);
            v
        };
        tokio::task::spawn_blocking(call).await.unwrap()
    }

    fn start(&mut self) {
        let context = (&raw const *self.seen).cast_mut().cast();
        self.running = unsafe { phone::riftdoor_start(self.dir.as_ptr(), configure, stopped, context) };
        assert!(!self.running.is_null());
    }

    fn stop(&mut self) {
        unsafe { phone::riftdoor_stop(std::mem::replace(&mut self.running, std::ptr::null_mut())) };
    }

    /// The system's settings once they have been set `n` times, and its end of the tunnel.
    async fn configured(&self, n: usize) -> (Value, UdpSocket) {
        self.until(|s| {
            assert!(s.settings.len() <= n, "set up once too often: {:?}", s.settings);
            (s.settings.len() == n).then(|| (s.settings[n - 1].clone(), UdpSocket::from_std(s.nic.take().unwrap()).unwrap()))
        })
        .await
    }

    async fn until<T>(&self, f: impl Fn(&mut Seen) -> Option<T>) -> T {
        for _ in 0..200 {
            if let Some(t) = f(&mut self.seen.lock().unwrap()) {
                return t;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("never happened: {:?}", self.seen.lock().unwrap().stopped);
    }
}

#[cfg(unix)]
impl Drop for App {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A DNS question for an address (1 for IPv4, 28 for IPv6).
#[cfg(unix)]
fn question(name: &str, kind: u8) -> Vec<u8> {
    let labels = name.split('.').flat_map(|l| [&[l.len() as u8], l.as_bytes()].concat());
    [7, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0].into_iter().chain(labels).chain([0, 0, kind, 0, 1]).collect()
}

#[cfg(unix)]
impl Device {
    /// Asks as a phone's system would, and gives the answer's code and last four bytes.
    async fn look_up(&self, name: &str, kind: u8) -> (u8, Ipv4Addr) {
        let (me, nic) = (SocketAddrV4::new(self.ip(), 4242), self.nic.as_ref().unwrap());
        let mut buf = [0; 2048];
        for _ in 0..10 {
            nic.send(&dns::packet(me, dns::resolver(0), &question(name, kind))).await.unwrap();
            let Ok(n) = timeout(Duration::from_secs(1), nic.recv(&mut buf)).await else { continue };
            let p = &buf[..n.unwrap()];
            assert_eq!(p[..28], dns::packet(dns::resolver(0), me, &p[28..])[..28], "from where it was asked, to who asked");
            assert_eq!(p[28..30], [7, 7]);
            return (p[31] & 15, <[u8; 4]>::try_from(&p[p.len() - 4..]).unwrap().into());
        }
        panic!("no answer about {name}");
    }
}

/// Answers every question with one address.
#[cfg(unix)]
async fn resolver(ip: Ipv4Addr) -> SocketAddr {
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = udp.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0; 512];
        while let Ok((n, from)) = udp.recv_from(&mut buf).await {
            udp.send_to(&[&buf[..n], &ip.octets()].concat(), from).await.unwrap();
        }
    });
    at
}

#[cfg(unix)]
#[tokio::test]
async fn a_phone() {
    let net = Net::start(false).await;
    // Both sign in as the app does, and one then runs as a computer.
    let nas = App::new(&net.dir.join("nas"));
    let mut app = App::new(&net.dir.join("phone"));
    let sign_in = |new, name, password| json!({"do": "sign_in", "new": new, "email": EMAIL, "password": password, "name": name, "server": net.url});
    let password = "correct horse battery";
    assert_eq!(app.call(json!({"do": "status"})).await, json!({"ok": {"email": null, "server": null, "status": null}}));
    assert_eq!(app.call(json!({"do": "exit", "name": "nas"})).await["code"], "signed_out");
    assert!(app.call(sign_in(true, "x", "short")).await["error"].as_str().unwrap().contains("12 characters"));
    assert_eq!(nas.call(sign_in(true, "NAS", password)).await, json!({"ok": "nas"}));
    assert_eq!(app.call(sign_in(false, "x", "wrong horse battery")).await["code"], "denied");
    assert_eq!(app.call(sign_in(false, "My phone", password)).await, json!({"ok": "my-phone"}));
    let device = |name: &str| {
        let dir = net.dir.join(name);
        Device { state: state::load(&dir).unwrap(), dir, nic: None, task: None }
    };
    let (mut nas, mut phone) = (device("nas"), device("phone"));
    nas.start();
    nas.until("was up", |s| s.connected).await;

    // Its system hears the address, and gives the interface.
    app.start();
    let (settings, nic) = app.configured(1).await;
    phone.nic = Some(nic);
    phone.until("was up", |s| s.connected && s.devices.len() == 1).await;
    let dns = ["10.213.255.254", "10.213.255.253"];
    assert_eq!(
        settings,
        json!({"addresses": [format!("{}/32", phone.ip())], "routes": ["10.213.0.0/16"], "dns": dns, "match_domains": ["rift"], "mtu": 1280})
    );
    assert_eq!(app.call(json!({"do": "status"})).await["ok"]["status"]["devices"][0]["name"], "nas");

    // Until something is in use, it doesn't look at anything by itself.
    assert_eq!(app.call(json!({"do": "name", "name": "pocket"})).await, json!({"ok": null}));
    assert_eq!(app.call(json!({"do": "status"})).await["ok"]["name"], "pocket", "before the tunnel has heard of it");
    sleep(Duration::from_secs(3)).await;
    assert_eq!(phone.status().name, "my-phone");
    unsafe { phone::riftdoor_changed(app.running) };
    phone.until("had its new name", |s| s.name == "pocket").await;

    // Names: ours are answered, and others by the network's own resolver.
    assert_eq!(phone.look_up("NAS.rift", 1).await, (0, nas.ip()));
    assert_eq!(phone.look_up("pocket.rift", 1).await, (0, phone.ip()));
    assert_eq!(phone.look_up("nas.rift", 28).await.0, 0);
    assert_eq!(phone.look_up("nope.rift", 1).await.0, 3);
    assert_eq!(phone.look_up("example.com", 1).await.0, 2, "nobody to ask yet");
    let there = Ipv4Addr::new(192, 0, 2, 7);
    let resolvers = std::ffi::CString::new(format!("junk! {}", resolver(there).await)).unwrap();
    unsafe { phone::riftdoor_moved(app.running, resolvers.as_ptr()) };
    while phone.look_up("example.com", 1).await != (0, there) {} // it may ask before the news is in
    unsafe { phone::riftdoor_moved(app.running, c"127.0.0.1:1".as_ptr()) }; // nobody is there
    while phone.look_up("example.com", 1).await.0 != 2 {}
    phone.until("was back", |s| s.connected).await;

    phone.reaches(&nas).await;
    nas.reaches(&phone).await;

    // Through an exit, lookups of others go to a public resolver, and nothing to the network's own.
    nas.state.offer_exit = true;
    nas.save();
    phone.until("was offered an exit", |s| s.devices[0].exit).await;
    assert_eq!(app.call(json!({"do": "exit", "name": "nas"})).await, json!({"ok": null}));
    assert!(app.call(json!({"do": "exit", "nmae": "nas"})).await["error"].is_string());
    assert_eq!(app.call(json!({"do": "status"})).await["ok"]["exit"], "nas");
    unsafe { phone::riftdoor_changed(app.running) };
    let (settings, nic) = app.configured(2).await;
    phone.nic = Some(nic);
    assert_eq!((&settings["routes"], &settings["match_domains"]), (&json!(["0.0.0.0/0", "::/0"]), &json!([""])));
    assert_eq!(phone.look_up("nas.rift", 1).await, (0, nas.ip()));
    let (me, public, q) = (SocketAddrV4::new(phone.ip(), 4242), "1.1.1.1:53".parse().unwrap(), question("example.com", 1));
    let mut buf = [0; 2048];
    phone.nic.as_ref().unwrap().send(&dns::packet(me, dns::resolver(1), &q)).await.unwrap();
    let n = timeout(Duration::from_secs(5), nas.nic.as_ref().unwrap().recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(buf[..n], dns::packet(me, public, &q));
    nas.nic.as_ref().unwrap().send(&dns::packet(public, me, &q)).await.unwrap();
    let n = timeout(Duration::from_secs(5), phone.nic.as_ref().unwrap().recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(buf[..n], dns::packet(dns::resolver(1), me, &q));

    // The exit goes away: lookups wait like everything else.
    nas.crash().await;
    phone.until("saw it leave", |s| !s.devices[0].online).await;
    phone.nic.as_ref().unwrap().send(&dns::packet(me, dns::resolver(0), &q)).await.unwrap();
    assert_eq!(phone.receive(Duration::from_secs(1)).await, None);

    app.stop();
    assert_eq!((phone.status().connected, app.seen.lock().unwrap().stopped.take()), (false, None));
    assert_eq!(app.seen.lock().unwrap().settings.len(), 2, "its system takes the tunnel down itself");

    // The app hears of it when the system refuses, when another device removes the phone, and when it's signed out.
    app.seen.lock().unwrap().refuse = true;
    app.start();
    assert!(app.until(|s| s.stopped.take()).await.contains("refused"));
    app.stop();
    app.seen.lock().unwrap().refuse = false;
    app.start();
    phone.until("was back", |s| s.connected).await;
    let remove = riftdoor::account::Change::Remove("pocket");
    let told = riftdoor::account::change_key(&nas.dir, password, remove, None, false).await.unwrap();
    assert!(told.contains("no other device"), "{told}");
    // Not while an exit is chosen, though: without the tunnel its traffic would go out in the open.
    phone.until("was signed out", |s| s.signed_out && s.note.contains("removed") && s.exit_problem.contains("blocked")).await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(app.seen.lock().unwrap().stopped, None);
    assert_eq!(app.call(json!({"do": "exit", "name": null})).await, json!({"ok": null}));
    unsafe { phone::riftdoor_changed(app.running) };
    assert!(app.until(|s| s.stopped.take()).await.contains("removed"));
    app.stop();
    assert_eq!(app.call(json!({"do": "log_out"})).await, json!({"ok": null}));
    assert_eq!(app.call(sign_in(false, "again", password)).await, json!({"ok": "again"}));
    assert_eq!(app.call(json!({"do": "status"})).await["ok"]["status"], Value::Null, "nothing left of last time");
    let delete = |password| json!({"do": "delete_account", "password": password});
    assert_eq!(app.call(delete("wrong horse battery")).await["code"], "denied");
    assert_eq!(app.call(delete(password)).await, json!({"ok": null}));
    app.start();
    assert!(app.until(|s| s.stopped.take()).await.contains("isn't signed in"));
}

/// What `account::add_passkey` sends for a passkey with these keys.
fn add_passkey(auth: &[u8], passkey: &PasswordKeys) -> Msg {
    let sealed = crypto::seal(&passkey.wrap, b"passkey", &[&keys().wrap[..], EMAIL.as_bytes()].concat());
    Msg::Passkey { auth: auth.into(), code: None, passkey: passkey.auth.into(), sealed }
}

#[tokio::test]
async fn a_passkey_logs_in_until_the_password_changes() {
    let net = Net::start(false).await;
    let (mut a, _b, _c) = three(&net).await;
    let (auth, passkey) = (keys().auth, crypto::passkey_keys(&crypto::random()));
    let enter = || net.say(Msg::LoginPasskey { passkey: passkey.auth.into() });

    assert_eq!(refused(enter().await), Code::Denied);
    assert_eq!(refused(net.say(add_passkey(&auth, &passkey)).await), Code::Other, "only from a signed-in device");
    assert_eq!(refused(net.ask(&a.state, add_passkey(&[9; 32], &passkey)).await), Code::Denied, "and only with the password");
    assert_eq!(refused(enter().await), Code::Denied);
    assert_eq!(net.ask(&a.state, add_passkey(&auth, &passkey)).await, Msg::Ok);
    assert_eq!(refused(net.ask(&a.state, add_passkey(&auth, &passkey)).await), Code::Other, "it's there already");
    assert_eq!(net.ask(&a.state, Msg::Passkeys { count: 0 }).await, Msg::Passkeys { count: 1 });

    // Removing a device changes the network key, and a passkey opens the new one.
    let (before, ..) = net.remove(&mut a, "c").await;
    let dir = net.dir.join("d");
    std::fs::create_dir_all(&dir).unwrap();
    account::sign_in_with_passkey(&dir, &net.url, &passkey, "d").await.unwrap();
    let mut d = Device { state: state::load(&dir).unwrap(), dir, nic: None, task: None };
    assert_eq!((&d.state.network, &d.state.email[..]), (&state::load(&a.dir).unwrap().network, EMAIL));
    assert_ne!(d.state.network, before.network);
    d.start();
    d.until("saw the others", |s| s.connected && s.devices.iter().filter(|d| d.online).count() == 2).await;
    a.until("saw it", |s| s.devices.iter().any(|d| d.name == "d" && d.online)).await;
    d.reaches(&a).await;
    // It is a device like any other, so it gets the next key too.
    let (_, kept, lost) = net.remove(&mut a, "b").await;
    assert_eq!((kept, lost), (vec!["d".to_string()], vec![]));

    // It needs no authenticator code, but adding or removing one does.
    let (secret, step) = (crypto::random::<20>().to_vec(), std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() / 30);
    let on = Msg::TwoFactor { auth: auth.into(), secret: secret.clone(), code: crypto::totp(&secret, step) };
    assert_eq!(net.ask(&a.state, on).await, Msg::Ok);
    assert_eq!(refused(net.ask(&a.state, add_passkey(&auth, &crypto::passkey_keys(&[8; 32]))).await), Code::NeedCode);
    let off = Msg::Passkey { auth: auth.into(), code: None, passkey: vec![], sealed: vec![] };
    assert_eq!(refused(net.ask(&a.state, off).await), Code::NeedCode);
    let session = enter().await;
    let Msg::Session { sealed: was, .. } = &session else { panic!("{session:?}") };

    // A new password ends it, since whoever knew the old one could have added it.
    let unlock = Msg::Unlock { auth: auth.into(), code: Some(crypto::totp(&secret, step + 1)) };
    let rekey = Msg::Rekey { was: was.clone(), sealed: vec![6; 72], auth: vec![5; 32], devices: vec![] };
    assert_eq!(net.ask_all(&a.state, vec![unlock, rekey]).await.1[1], Msg::Ok);
    assert_eq!(refused(enter().await), Code::Denied);
}

#[tokio::test]
async fn removed_passkeys_are_out() {
    let net = Net::start(true).await;
    let (auth, passkey) = (keys().auth.to_vec(), |n| Msg::LoginPasskey { passkey: vec![n; 32] });
    let mut devices = Vec::new();
    for (n, email) in [(1, EMAIL), (2, "you@example.com")] {
        let s = net.say(Msg::Signup { email: email.into(), auth: auth.clone(), sealed: vec![n; 72], code: None }).await;
        let Msg::Session { token, id, .. } = s else { panic!("{s:?}") };
        let d = node::new_state(net.url.clone(), email.into(), id, token, &Vault::default(), "a".into());
        let add = Msg::Passkey { auth: auth.clone(), code: None, passkey: vec![n; 32], sealed: vec![n + 10; 72] };
        assert_eq!(net.ask(&d, add).await, Msg::Ok);
        devices.push(d);
    }
    let gives = |m: Msg, n: u8| matches!(m, Msg::Session { sealed, passkey, .. } if sealed == [n; 72] && passkey == [n + 10; 72]);
    let off = |auth| Msg::Passkey { auth, code: None, passkey: vec![], sealed: vec![] };
    assert_eq!(refused(net.ask(&devices[0], off(vec![9; 32])).await), Code::Denied);
    assert!(gives(net.say(passkey(1)).await, 1));
    assert_eq!(net.ask(&devices[0], off(auth.clone())).await, Msg::Ok);
    assert_eq!(refused(net.say(passkey(1)).await), Code::Denied);
    assert!(gives(net.say(passkey(2)).await, 2), "someone else's stays");
    assert_eq!(net.ask(&devices[1], Msg::DeleteAccount { auth, code: None }).await, Msg::Ok);
    assert_eq!(refused(net.say(passkey(2)).await), Code::Denied, "it goes with its account");
}

#[tokio::test]
async fn the_passkey_page_runs_only_its_own_script() {
    let net = Net::start(false).await;
    let mut s = TcpStream::connect(net.url.trim_start_matches("http://")).await.unwrap();
    s.write_all(b"GET /passkey HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut page = String::new();
    s.read_to_string(&mut page).await.unwrap();
    let nonce = page.split("script-src 'nonce-").nth(1).unwrap().split('\'').next().unwrap();
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("default-src 'none'") && page.contains("frame-ancestors 'none'"));
    assert!(page.contains(&format!("<script nonce=\"{nonce}\">")) && !page.contains("NONCE"));
}

/// A mail server for one mail: gives its recipient and text.
async fn take_mail(l: &TcpListener) -> (String, String) {
    let mut s = BufReader::new(l.accept().await.unwrap().0);
    let (mut to, mut text, mut data) = (String::new(), String::new(), false);
    s.write_all(b"220 hello\r\n").await.unwrap();
    loop {
        let mut line = String::new();
        s.read_line(&mut line).await.unwrap();
        let reply = match line.trim_end() {
            "." => {
                s.write_all(b"250 queued\r\n").await.unwrap();
                return (to, text);
            }
            _ if data => {
                text += &line;
                continue;
            }
            "DATA" => {
                data = true;
                "354 go on\r\n"
            }
            l if l.starts_with("EHLO") => "250-hi\r\n250 8BITMIME\r\n",
            l => {
                to = l.strip_prefix("RCPT TO:").map_or(to, Into::into);
                "250 ok\r\n"
            }
        };
        s.write_all(reply.as_bytes()).await.unwrap();
    }
}

#[tokio::test]
async fn an_account_needs_the_code_from_its_mail() {
    let smtp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mail = Mail::parse(&format!("smtp://{}", smtp.local_addr().unwrap()), "door@example.com").unwrap();
    let net = Net::start_with(true, Some(mail)).await;
    let signup = |email: &str, auth: u8, code: Option<&str>| {
        net.say(Msg::Signup { email: email.into(), auth: vec![auth; 32], sealed: vec![1; 72], code: code.map(Into::into) })
    };
    let (reply, (to, text)) = tokio::join!(signup(" Me@example.com", 1, None), take_mail(&smtp));
    assert_eq!((refused(reply), to.as_str()), (Code::Confirm, "<me@example.com>"));
    let year = text.split("\r\nDate: ").nth(1).unwrap().split(' ').nth(2).unwrap();
    assert!(year.parse::<u32>().unwrap() > 2025, "{text}");
    let code = text.split("Your Riftdoor code is ").nth(1).unwrap().split("\r\n").next().unwrap();

    assert_eq!(refused(net.say(login(&[1; 32], None)).await), Code::Denied, "no account until then");
    assert_eq!(refused(signup(EMAIL, 1, Some("000000000000")).await), Code::Confirm);
    assert_eq!(refused(signup("you@example.com", 1, Some(code)).await), Code::Confirm, "another address");
    assert_eq!(refused(signup(EMAIL, 2, Some(code)).await), Code::Confirm, "another password");
    assert!(matches!(signup(EMAIL, 1, Some(&code.to_uppercase())).await, Msg::Session { .. }));

    // The code can't change a password, and only the mailbox's owner hears that the address has an account.
    let (reply, (_, text)) = tokio::join!(signup(EMAIL, 2, None), take_mail(&smtp));
    assert_eq!(refused(reply), Code::Confirm);
    let code = text.split("Your Riftdoor code is ").nth(1).unwrap().split("\r\n").next().unwrap();
    assert_eq!(refused(signup(EMAIL, 2, Some(code)).await), Code::Other);
    assert_eq!(refused(net.say(login(&[2; 32], None)).await), Code::Denied);
    assert!(matches!(net.say(login(&[1; 32], None)).await, Msg::Session { .. }));

    for _ in 0..3 {
        let (reply, _) = tokio::join!(signup(EMAIL, 3, None), take_mail(&smtp));
        assert_eq!(refused(reply), Code::Confirm);
    }
    assert_eq!(refused(signup(EMAIL, 3, None).await), Code::Other, "no more mail to one address this hour");
}

#[tokio::test]
async fn a_closed_server_sends_no_mail() {
    let smtp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mail = Mail::parse(&format!("smtp://{}", smtp.local_addr().unwrap()), "door@example.com").unwrap();
    let net = Net::start_with(false, Some(mail)).await;
    let (_, (_, text)) = tokio::join!(net.say(signup(vec![1; 72])), take_mail(&smtp));
    let code = text.split("Your Riftdoor code is ").nth(1).unwrap().split("\r\n").next().unwrap();
    let first = Msg::Signup { email: EMAIL.into(), auth: keys().auth.into(), sealed: vec![1; 72], code: Some(code.into()) };
    assert!(matches!(net.say(first).await, Msg::Session { .. }));
    let Msg::Error { text, .. } = net.say(signup(vec![1; 72])).await else { panic!() };
    assert!(text.contains("isn't taking new accounts"), "{text}");
    assert!(timeout(Duration::from_millis(200), smtp.accept()).await.is_err());
}

/// For the phone apps' own tests to run against (apple/test.sh): a server that anyone may sign up to, and an account that
/// takes a two-factor code, with nas, which is an exit and answers for the whole internet, laptop, and pi, which is offline.
#[cfg(unix)]
#[tokio::test]
#[ignore = "runs until it's killed"]
async fn a_network_for_apps() {
    let smtp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mail = Mail::parse(&format!("smtp://{}", smtp.local_addr().unwrap()), "door@example.com").unwrap();
    let (net, password) = (Net::start_with(true, Some(mail)).await, "correct horse battery");
    let mailed = |(_, text): (String, String)| text.split("Your Riftdoor code is ").nth(1).unwrap().split("\r\n").next().unwrap().to_string();
    let mut devices = Vec::new();
    for name in ["nas", "laptop", "pi"] {
        let app = App::new(&net.dir.join(name));
        let mut sign_in = json!({"do": "sign_in", "new": name == "nas", "email": EMAIL, "password": password, "name": name, "server": net.url});
        if name == "nas" {
            let (reply, mail) = tokio::join!(app.call(sign_in.clone()), take_mail(&smtp));
            assert_eq!(reply["code"], "confirm");
            sign_in["code"] = mailed(mail).into();
        }
        assert_eq!(app.call(sign_in).await, json!({"ok": name}));
        let dir = net.dir.join(name);
        let mut d = Device { state: state::load(&dir).unwrap(), dir, nic: None, task: None };
        d.state.offer_exit = name == "nas";
        d.save();
        d.start();
        d.until("was up", |s| s.connected).await;
        devices.push(d);
    }
    tokio::spawn(answer_pings(devices[0].nic.take().unwrap()));
    devices[2].crash().await;
    let (me, secret) = (&devices[0].state, b"12345678901234567890".to_vec());
    let step = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() / 30;
    let (auth, code) = (crypto::password_keys("127.0.0.1", EMAIL, password).auth.into(), crypto::totp(&secret, step - 1));
    assert_eq!(net.ask(me, Msg::TwoFactor { auth, secret, code }).await, Msg::Ok);
    println!("ready: {}", net.url);
    // So that an app sees traffic and how it gets there.
    let laptop = devices.remove(1);
    tokio::spawn(async move {
        loop {
            for ip in laptop.status().devices.iter().filter(|d| d.online).map(|d| d.ip) {
                laptop.send(laptop.ip(), ip, &[0; 1200]).await;
            }
            sleep(Duration::from_millis(500)).await;
        }
    });
    loop {
        println!("code: {}", mailed(take_mail(&smtp).await));
    }
}

/// Answers every ping, whatever address it was for.
async fn answer_pings(nic: UdpSocket) {
    let mut p = [0; 2048];
    while let Ok(n) = nic.recv(&mut p).await {
        if n < 28 || p[9] != 1 || p[20] != 8 {
            continue;
        }
        let (src, dst): ([u8; 4], [u8; 4]) = (p[12..16].try_into().unwrap(), p[16..20].try_into().unwrap());
        p[12..16].copy_from_slice(&dst);
        p[16..20].copy_from_slice(&src);
        p[20..24].fill(0);
        let sum: u32 = p[20..n].chunks(2).map(|c| u32::from(c[0]) << 8 | u32::from(*c.get(1).unwrap_or(&0))).sum();
        let sum = (sum & 0xffff) + (sum >> 16);
        let sum = !((sum & 0xffff) + (sum >> 16)) as u16;
        p[22..24].copy_from_slice(&sum.to_be_bytes());
        let _ = nic.send(&p[..n]).await;
    }
}

async fn output(command: &str) -> (bool, String) {
    let (shell, flag) = if cfg!(windows) { ("cmd", "/C") } else { ("sh", "-c") };
    let mut c = std::process::Command::new(shell);
    c.args([flag, command]);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap()).await.unwrap();
    (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into())
}

/// Waits until a command succeeds, or until it fails.
async fn until(ok: bool, command: &str) {
    let mut last = String::new();
    for _ in 0..20 {
        match output(command).await {
            (done, _) if done == ok => return println!("ok: {}{command}", if ok { "" } else { "not " }),
            (_, out) => last = out,
        }
        sleep(Duration::from_millis(500)).await;
    }
    let machine = output(if cfg!(windows) {
        "ipconfig /all & route print"
    } else {
        "ifconfig || ip addr; netstat -rn; ip rule; cat ${TMPDIR:-/tmp}/riftdoor-test-*/*/status.json"
    })
    .await
    .1;
    panic!("never {}: {command}\n{last}\n{machine}", if ok { "worked" } else { "stopped working" });
}

fn ping(to: &str) -> String {
    // Windows' ping counts "unreachable" as an answer.
    match std::env::consts::OS {
        "windows" => format!("ping -n 1 -w 2000 {to} | findstr TTL="),
        "macos" => format!("ping -c1 -t2 {to}"),
        _ => format!("ping -c1 -W2 {to}"),
    }
}

/// Whether other programs can send around the tunnel from the real interface's own address: to the internet by TCP, by UDP
/// and by IPv6; to the local network, whose resolver mustn't be asked; and to an address of ours that it claims to have.
#[cfg(windows)]
async fn ways_out() -> String {
    let script = r#"
        $route = Get-NetRoute 0.0.0.0/0 | sort { $_.RouteMetric + $_.InterfaceMetric } | select -First 1
        $lan = (Get-NetIPAddress -InterfaceIndex $route.ifIndex -AddressFamily IPv4 | select -First 1).IPAddress
        function from($ip) { New-Object Net.IPEndPoint ([Net.IPAddress]$ip), 0 }
        function tcp($from, $to, $port) {
            $s = New-Object Net.Sockets.TcpClient (from $from)
            try { [void]$s.ConnectAsync([Net.IPAddress]$to, $port).Wait(2000); 'open' } catch {
                # Forbidden, rather than no answer.
                if ($_.Exception.GetBaseException().ErrorCode -eq 10013) { 'closed' } else { 'open' }
            }
        }
        function time($to) { # asks a time server, which has to answer
            $s = New-Object Net.Sockets.UdpClient (from $lan)
            $s.Client.ReceiveTimeout = 1000
            for ($i = 0; $i -lt 4; $i++) {
                try { [void]$s.Send([byte[]](,0x1b + ,0 * 47), 48, $to, 123); [void]$s.Receive([ref](from 0.0.0.0)); return 'open' } catch {}
            }
            'closed'
        }
        (tcp $lan 1.1.1.1 443), (time 162.159.200.1), (tcp 2001:db8::2 2606:4700::1111 443), (tcp $lan $route.NextHop 53), (tcp $lan $route.NextHop 54), (tcp $lan 10.213.0.1 80) -join ' '
    "#;
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-Command", script]);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap()).await.unwrap();
    println!("{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().into()
}

/// Or a test that fails would leave the machine without internet, as it should be with an exit chosen.
struct LetOut;

impl Drop for LetOut {
    fn drop(&mut self) {
        let _ = riftdoor::tun::leave_exit();
    }
}

/// This machine's own interface, routes, names and DNS, with a peer that answers for the whole internet. Needs root, and
/// changes the routes of the machine it runs on: for CI, or a virtual machine.
#[test]
#[ignore = "needs root and changes routes"]
fn the_real_interface() {
    let _let_out = LetOut; // after the runtime, whose end stops Riftdoor, and that leaves traffic blocked
    tokio::runtime::Runtime::new().unwrap().block_on(real_interface())
}

async fn real_interface() {
    // How each system looks up its resolvers and names, and gets a route to 1.1.1.1 of its own, as a hostile network hands out.
    let [dns, names, around, back] = match std::env::consts::OS {
        "macos" => [
            "scutil --dns | grep 9.9.9.9",
            "grep rift /etc/hosts",
            "route -n add -host 1.1.1.1 $(route -n get default | awk '/gateway/ {print $2}')",
            "route -n delete -host 1.1.1.1",
        ],
        "windows" => [
            "netsh interface ipv4 show dnsservers | findstr 9.9.9.9",
            "findstr rift C:\\Windows\\System32\\drivers\\etc\\hosts",
            "powershell -NoProfile -Command route add 1.1.1.1 (Get-NetRoute 0.0.0.0/0)[0].NextHop",
            "route delete 1.1.1.1",
        ],
        _ => [
            "(resolvectl dns; cat /etc/resolv.conf) 2>/dev/null | grep 9.9.9.9",
            "grep rift /etc/hosts",
            "ip route add 1.1.1.1 $(ip route show default | head -1 | cut -d' ' -f2-5)",
            "ip route del 1.1.1.1",
        ],
    };
    let net = Net::start(false).await;
    let vault = Vault::default();
    let mut peer = net.device("peer", net.say(signup(vault.seal(&keys().wrap))).await, &vault);
    peer.state.offer_exit = true;
    peer.save();
    peer.until("was up", |s| s.ip.is_some()).await;
    tokio::spawn(answer_pings(peer.nic.take().unwrap()));
    #[cfg(windows)]
    {
        // Somewhere for IPv6 to leak to, which CI machines don't have.
        let on_lan = "$i = (Get-NetRoute 0.0.0.0/0)[0].ifIndex; netsh interface ipv6 add address $i 2001:db8::2/64 store=active; \
            netsh interface ipv6 add route ::/0 $i 2001:db8::1 store=active";
        println!("{}", output(&format!("powershell -NoProfile -Command {on_lan}")).await.1);
        sleep(Duration::from_secs(4)).await; // until nobody else turned out to have the address
        assert_eq!(ways_out().await, "open open open open open open");
    }

    let Msg::Session { token, id, .. } = net.say(login(&keys().auth, None)).await else { panic!() };
    let state = node::new_state(net.url.clone(), EMAIL.into(), id, token, &vault, "real".into());
    let mut real = Device { dir: net.dir.join("real"), state, nic: None, task: None };
    real.save();
    // As if the server had once been there, too.
    state::remember(&real.dir, &state::Memory { servers: vec!["1.0.0.1:443".parse().unwrap()], ..Default::default() }).unwrap();
    let start = |real: &Device| {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (dir, tun) = (real.dir.clone(), Tun::create().unwrap());
        (stop, tokio::spawn(async move { node::run(dir, tun, async { drop(stopped.await) }).await.unwrap() }))
    };
    let (stop, running) = start(&real);
    // The peer answers nothing but pings, so whatever `open` reaches, it reached in the open. 203.0.113.0/24 is for
    // documentation: nothing on the internet answers there, so only the exit can.
    let open = &format!("curl -sko {} -m5 https://1.1.1.1", if cfg!(windows) { "NUL" } else { "/dev/null" });
    let internet = &ping("203.0.113.9");
    until(true, &ping("peer.rift")).await;
    until(true, open).await;
    until(false, internet).await;
    until(false, dns).await;

    real.state.exit = Some(peer.key());
    real.save();
    until(true, internet).await;
    until(true, dns).await;
    #[cfg(windows)]
    assert_eq!(ways_out().await, "closed closed closed closed open closed");
    sleep(Duration::from_secs(8)).await; // the server's connection has been made anew by now
    until(true, internet).await;
    // Our own sockets go around it, whichever kind they are: a real resolver answers them.
    for to in ["9.9.9.9:53", "[::ffff:9.9.9.9]:53"] {
        let to: SocketAddr = to.parse().unwrap();
        let s = socket2::Socket::new(socket2::Domain::for_address(to), socket2::Type::DGRAM, None).unwrap();
        s.set_only_v6(false).ok();
        riftdoor::tun::bypass(&(&s).into(), to.is_ipv6());
        if cfg!(target_os = "macos") {
            s.connect(&to.into()).unwrap(); // there is a way, but the firewall only lets Riftdoor's own port take it
            continue;
        }
        s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let query = b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x07example\x03com\0\0\x01\0\x01";
        let answered = (0..5).any(|_| {
            s.send_to(query, &to.into()).unwrap();
            s.recv(&mut [std::mem::MaybeUninit::uninit(); 512]).is_ok()
        });
        assert!(answered, "nothing came back from {to}");
    }

    until(true, around).await;
    if cfg!(target_os = "macos") {
        until(true, "curl -sko /dev/null -m5 --interface $(route -n get default | awk '/interface/ {print $2}') https://1.0.0.1").await;
        until(false, "sudo -u nobody curl -sko /dev/null -m5 --interface $(route -n get default | awk '/interface/ {print $2}') https://1.0.0.1")
            .await;
    }
    assert!(!output(open).await.0, "a narrower route led around the exit");
    until(true, back).await;
    peer.crash().await;
    until(false, internet).await;
    real.until("saw the exit leave", |s| s.exit_problem.contains("away")).await;
    assert!(!output(open).await.0, "traffic went out in the open when the exit died");
    until(true, around).await;
    stop.send(()).unwrap();
    running.await.unwrap();
    assert!(!output(open).await.0, "traffic went out in the open when Riftdoor stopped");
    #[cfg(windows)]
    assert_eq!(ways_out().await, "closed closed closed closed open closed");
    riftdoor::tun::leave_exit().unwrap();
    until(true, open).await;
    until(true, back).await;
    until(true, open).await;
    #[cfg(windows)]
    assert_eq!(ways_out().await, "open open open open open open");

    peer.start();
    tokio::spawn(answer_pings(peer.nic.take().unwrap()));
    real.state.exit = None;
    real.save();
    let (stop, running) = start(&real);
    until(true, &ping("peer.rift")).await;
    until(false, internet).await;
    until(true, open).await;
    #[cfg(windows)]
    assert_eq!(ways_out().await, "open open open open open closed");
    // What keeps other networks from our addresses comes back too, with no exit in use.
    #[cfg(unix)]
    {
        let mac = cfg!(target_os = "macos");
        until(true, if mac { "pfctl -a com.apple/riftdoor -F all" } else { "iptables -F INPUT" }).await;
        until(true, if mac { "pfctl -a com.apple/riftdoor -s rules | grep 10.213" } else { "iptables -S INPUT | grep 10.213" }).await;

        // The other way around: this machine is the exit, and a real server on the internet has to answer through it.
        let mut guest = log_in(&net, "guest").await;
        guest.until("saw the exit-to-be", |s| s.ip.is_some() && s.devices.iter().any(|d| d.name == "real" && d.online)).await;
        let answered = async |guest: &Device, tries: usize| {
            let port = 0xd000 | u16::from_be_bytes(crypto::random()) >> 4;
            let to = SocketAddrV4::new(Ipv4Addr::new(9, 9, 9, 9), 53);
            let query = dns::packet(SocketAddrV4::new(guest.ip(), port), to, &question("one.one.one.one", 1));
            for _ in 0..tries {
                guest.nic.as_ref().unwrap().send(&query).await.unwrap();
                while let Some((src, body)) = guest.receive(Duration::from_secs(1)).await {
                    assert_eq!((src, &body[..2]), (*to.ip(), &[0, 53][..]));
                    if body[2..4] == port.to_be_bytes() {
                        return true; // and not a late answer to an earlier one
                    }
                }
            }
            false
        };
        guest.state.exit = Some(real.key());
        guest.save();
        assert!(!answered(&guest, 3).await, "it isn't an exit yet");
        real.state.offer_exit = true;
        real.save();
        guest.until("used the exit", |s| s.devices.iter().any(|d| d.exit && d.using_exit)).await;
        let ok = answered(&guest, 20).await;
        let rules = if cfg!(target_os = "macos") { "pfctl -a com.apple/riftdoor -s nat; pfctl -s all" } else { "iptables-save || nft list ruleset" };
        assert!(ok, "nothing came back through the exit:\n{}", output(rules).await.1);
        println!("ok: being an exit");
        real.state.offer_exit = false;
        real.save();
        let nat = if cfg!(target_os = "macos") {
            "pfctl -a com.apple/riftdoor -s nat 2>/dev/null | grep nat"
        } else {
            "iptables-save | grep 10.213 | grep MASQUERADE"
        };
        until(false, nat).await;
        assert!(!answered(&guest, 3).await, "it is no exit any more");
    }
    stop.send(()).unwrap();
    running.await.unwrap();
    until(false, names).await;
    until(false, dns).await;
}

// ---- A dishonest server ----

/// A server that is nothing but a socket, saying whatever a dishonest one might.
struct Rogue {
    listener: tokio::net::TcpListener,
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
}

/// A device signed in to such a server.
async fn rogue(name: &str, vault: &Vault) -> (Device, Rogue) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let dir = std::env::temp_dir().join(format!("riftdoor-test-{:016x}", u64::from_be_bytes(crypto::random())));
    let state = node::new_state(url, EMAIL.into(), 1, vec![0; 32], vault, name.into());
    let mut d = Device { dir, state, nic: None, task: None };
    d.save();
    d.start();
    let (r, w) = accept(&listener).await;
    (d, Rogue { listener, r, w })
}

async fn accept(listener: &tokio::net::TcpListener) -> (BufReader<OwnedReadHalf>, OwnedWriteHalf) {
    let (s, _) = listener.accept().await.unwrap();
    let (r, mut w) = s.into_split();
    let mut r = BufReader::new(r);
    proto::read_head(&mut r).await.unwrap();
    w.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n").await.unwrap();
    assert!(matches!(proto::read(&mut r).await.unwrap(), Frame::Msg(Msg::Hello { .. })));
    (r, w)
}

impl Rogue {
    /// The device connects again, as it does when it turns an exit on, or when the server hangs up.
    async fn again(&mut self) {
        (self.r, self.w) = accept(&self.listener).await;
    }

    async fn say(&mut self, m: Msg) {
        proto::write(&mut self.w, &Frame::Msg(m)).await.unwrap();
    }

    /// The address the device asks for next.
    async fn put(&mut self) -> u16 {
        loop {
            if let Frame::Msg(Msg::Put { slot, .. }) = proto::read(&mut self.r).await.unwrap() {
                return slot;
            }
        }
    }
}

/// A server that says every address is taken would, without an end to it, get a device to the one it wants.
#[tokio::test]
async fn a_server_cant_walk_a_device_through_addresses() {
    let (d, mut server) = rogue("victim", &Vault::default()).await;
    server.say(Msg::Ready { udp: 1 }).await;
    let mut seen = std::collections::HashSet::from([server.put().await]);
    for _ in 0..300 {
        server.say(Msg::Error { code: Code::SlotTaken, text: String::new() }).await;
        seen.extend(timeout(Duration::from_millis(if seen.len() < 8 { 2000 } else { 5 }), server.put()).await);
    }
    assert_eq!(seen.len(), 8);
    d.until("said so", |s| s.note.contains("taken")).await;
    let _ = std::fs::remove_dir_all(&d.dir);
}

/// Whatever number the server gives another device.
#[tokio::test]
async fn the_exit_is_the_device_that_was_chosen() {
    let vault = Vault::default();
    let (mut d, mut server) = rogue("laptop", &vault).await;
    let device = |name: &str, slot: u16| {
        let r = serde_json::to_vec(&Record { name: name.into(), key: vec![slot as u8; 32], exit: true, proof: vec![] }).unwrap();
        Msg::Peer { id: 7, slot, record: crypto::seal(&vault.network, &proto::record_aad(7, slot), &r), online: true }
    };
    server.say(device("home", 100)).await;
    server.say(Msg::Ready { udp: 1 }).await;
    d.until("saw home", |s| s.devices.iter().any(|x| x.name == "home" && x.exit)).await;
    d.state.exit = Some(d.status().devices[0].key);
    d.save();
    server.again().await;
    server.say(device("home", 100)).await;
    server.say(Msg::Ready { udp: 1 }).await;
    d.until("used home", |s| s.connected && s.devices.iter().any(|x| x.name == "home" && x.using_exit)).await;
    server.say(device("vps", 200)).await;
    sleep(Duration::from_secs(2)).await;
    let s = d.status();
    let _ = std::fs::remove_dir_all(&d.dir);
    assert!(!s.devices.iter().any(|x| x.name == "vps" && x.using_exit), "the exit is now another device: {:?}", s.devices);
}

/// An exit answers for the internet: not for this machine itself, its local network or anything else that isn't.
#[tokio::test]
async fn an_exit_answers_for_the_internet_only() {
    let net = Net::start(false).await;
    let (mut a, mut b, _c) = three(&net).await;
    b.state.offer_exit = true;
    b.save();
    a.until("was offered an exit", |s| s.devices.iter().any(|d| d.exit)).await;
    a.state.exit = Some(b.key());
    a.save();
    a.until("used it", |s| s.devices.iter().any(|d| d.using_exit)).await;
    b.reaches(&a).await;
    let mut got = Vec::new();
    for src in ["127.0.0.1", "192.168.1.1", "169.254.169.254", "100.100.1.1", "224.0.0.251", "255.255.255.255", "0.0.0.0"] {
        b.send(src.parse().unwrap(), a.ip(), b"spoofed").await;
        got.extend(a.receive(Duration::from_millis(500)).await.map(|(from, _)| from));
    }
    assert!(got.is_empty(), "the exit's packets were taken as coming from {got:?}");
}

/// Not even when the server takes the first one off the list before it shows the other.
#[tokio::test]
async fn an_address_stays_with_its_device() {
    let vault = Vault::default();
    let (d, mut server) = rogue("laptop", &vault).await;
    let device = |id: u64, slot: u16, name: &str| {
        let r = serde_json::to_vec(&Record { name: name.into(), key: crypto::random::<32>().to_vec(), exit: false, proof: vec![] }).unwrap();
        Msg::Peer { id, slot, record: crypto::seal(&vault.network, &proto::record_aad(id, slot), &r), online: true }
    };
    server.say(device(10, 100, "nas")).await;
    server.say(Msg::Ready { udp: 1 }).await;
    d.until("saw the nas", |s| s.devices.iter().any(|x| x.name == "nas")).await;
    drop((server.r, server.w));
    (server.r, server.w) = accept(&server.listener).await;
    server.say(device(11, 100, "phone")).await;
    // Names that two devices want lead to the first address, so nobody may have it.
    server.say(device(12, 0, "nobody")).await;
    server.say(Msg::Ready { udp: 1 }).await;
    sleep(Duration::from_secs(2)).await;
    let s = d.status();
    let _ = std::fs::remove_dir_all(&d.dir);
    assert!(s.devices.is_empty() && s.strangers == [11, 12], "10.213.0.100 was the nas, and now is: {:?}", s.devices);
}
