//! A real server and real devices in one process. Their network interfaces are socket pairs, so no test needs root;
//! tests/e2e.sh covers the interface, NAT and exits in containers.

use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Duration;

use riftdoor::crypto::{self, PasswordKeys};
use riftdoor::link::connect;
use riftdoor::proto::{Code, Msg};
use riftdoor::state::{self, State, Status};
use riftdoor::{node, server, tun::Tun};
use tokio::net::UnixDatagram;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

struct Net {
    url: String,
    dir: PathBuf,
}

impl Net {
    async fn start(open: bool) -> Net {
        let dir = std::env::temp_dir().join(format!("riftdoor-test-{:016x}", u64::from_be_bytes(crypto::random())));
        std::fs::create_dir_all(&dir).unwrap();
        let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let db = dir.join("server.db").to_str().unwrap().into();
        let s = server::start(server::Config { db, http: local, udp: local, public_udp: None, open_signup: open, trust_proxy: false }).await.unwrap();
        Net { url: format!("http://{}", s.http), dir }
    }

    async fn say(&self, m: Msg) -> Msg {
        let mut link = connect(&self.url, &mut Vec::new()).await.unwrap();
        link.send(m).await.unwrap();
        link.next().await.unwrap()
    }

    /// As a signed-in command.
    async fn ask(&self, s: &State, m: Msg) -> Msg {
        let mut link = connect(&self.url, &mut Vec::new()).await.unwrap();
        link.send(Msg::Hello { token: s.token.clone(), watch: true }).await.unwrap();
        while !matches!(link.next().await.unwrap(), Msg::Ready { .. }) {}
        link.send(m).await.unwrap();
        link.next().await.unwrap()
    }

    fn device(&self, name: &str, session: Msg, network: &[u8]) -> Device {
        let Msg::Session { token, id, .. } = session else { panic!("{session:?}") };
        let state = node::new_state(self.url.clone(), "me@example.com".into(), id, token, network.into(), name.into());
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

struct Device {
    dir: PathBuf,
    state: State,
    nic: Option<UnixDatagram>,
    task: Option<JoinHandle<()>>,
}

impl Device {
    fn save(&self) {
        state::save(&self.dir, &self.state).unwrap();
    }

    fn start(&mut self) {
        let (ours, theirs) = std::os::unix::net::UnixDatagram::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        self.nic = Some(UnixDatagram::from_std(ours).unwrap());
        let (dir, tun) = (self.dir.clone(), Tun::from_fd(OwnedFd::from(theirs), None, false).unwrap());
        self.task = Some(tokio::spawn(async move {
            let _ = node::run(dir, tun, std::future::pending()).await;
        }));
    }

    /// Dies without a goodbye.
    async fn crash(&mut self) {
        let t = self.task.take().unwrap();
        t.abort();
        let _ = t.await;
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
    Msg::Signup { email: EMAIL.into(), auth: keys().auth.into(), sealed }
}

fn login(auth: &[u8], code: Option<String>) -> Msg {
    Msg::Login { email: EMAIL.into(), auth: auth.into(), code }
}

async fn three(net: &Net) -> (Device, Device, Device) {
    let network = crypto::random::<32>();
    let a = net.device("a", net.say(signup(crypto::seal(&keys().wrap, b"network", &network))).await, &network);
    let session = net.say(login(&keys().auth, None)).await;
    let Msg::Session { sealed, .. } = &session else { panic!("{session:?}") };
    assert_eq!(crypto::open(&keys().wrap, b"network", sealed).unwrap(), network, "a new device learns the network key");
    let b = net.device("b", session, &network);
    let c = net.device("c", net.say(login(&keys().auth, None)).await, &network);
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
    let (mut a, mut b, _c) = three(&net).await;
    let out = Ipv4Addr::new(1, 1, 1, 1);
    b.state.offer_exit = true;
    b.save();
    a.until("was offered an exit", |s| s.devices.iter().any(|d| d.exit)).await;
    a.state.exit = Some(b.state.id);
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
    b.send(out, a.ip(), b"back").await;
    assert_eq!(a.receive(Duration::from_secs(5)).await, Some((out, b"back".to_vec())));
    // The exit may answer for the internet, but not for another device.
    b.send(Ipv4Addr::new(10, 213, 9, 9), a.ip(), b"forged").await;
    assert_eq!(a.receive(Duration::from_secs(1)).await, None);
}

#[tokio::test]
async fn removed_devices_are_out() {
    let net = Net::start(false).await;
    let (a, b, c) = three(&net).await;
    a.reaches(&b).await;
    assert_eq!(net.ask(&c.state, Msg::Remove { id: b.state.id }).await, Msg::Ok);
    a.until("forgot b", |s| s.devices.len() == 1).await;
    b.until("knew it was removed", |s| s.note.contains("removed") && s.devices.is_empty()).await;
    b.send(b.ip(), a.ip(), b"still here?").await;
    assert_eq!(a.receive(Duration::from_secs(1)).await, None);
}

#[tokio::test]
async fn devices_the_server_makes_up_are_ignored() {
    let net = Net::start(false).await;
    let (a, ..) = three(&net).await;
    // It signs in with the password's hash, as the server could, but doesn't know the network key.
    let _fake = net.device("fake", net.say(login(&keys().auth, None)).await, &crypto::random::<32>());
    sleep(Duration::from_secs(3)).await;
    assert_eq!(a.status().devices.len(), 2);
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
    let network = crypto::random::<32>();
    let s = net.say(signup(vec![1; 72])).await;
    let Msg::Session { token, id, .. } = s else { panic!("{s:?}") };
    let me = node::new_state(net.url.clone(), EMAIL.into(), id, token, network.into(), "a".into());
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
    let change = Msg::Password { auth: auth.clone(), code: None, new_auth: vec![5; 32], sealed: vec![6; 72] };
    assert_eq!(net.ask(&me, change).await, Msg::Ok);
    assert_eq!(refused(net.say(login(&auth, None)).await), Code::Denied);
    assert!(matches!(net.say(login(&[5; 32], None)).await, Msg::Session { sealed, .. } if sealed == [6; 72]));

    assert_eq!(refused(net.ask(&me, Msg::DeleteAccount { auth, code: None }).await), Code::Denied);
    assert_eq!(net.ask(&me, Msg::DeleteAccount { auth: vec![5; 32], code: None }).await, Msg::Ok);
    assert_eq!(refused(net.say(login(&[5; 32], None)).await), Code::Denied);
    assert_eq!(refused(net.say(Msg::Hello { token: me.token, watch: true }).await), Code::SignedOut);
}

/// Answers every ping, whatever address it was for.
async fn answer_pings(nic: UnixDatagram) {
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

async fn output(command: &'static str) -> (bool, String) {
    let out = tokio::task::spawn_blocking(move || std::process::Command::new("sh").args(["-c", command]).output().unwrap()).await.unwrap();
    (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into())
}

async fn works(command: &'static str) {
    let mut last = String::new();
    for _ in 0..20 {
        match output(command).await {
            (true, _) => return println!("ok: {command}"),
            (false, out) => last = out,
        }
        sleep(Duration::from_millis(500)).await;
    }
    panic!("never worked: {command}\n{last}\n{}", output("ifconfig || ip addr; netstat -rn").await.1);
}

/// This machine's own interface, routes, names and DNS, with a peer that answers for the whole internet. Needs root, and
/// changes the routes of the machine it runs on: for CI, or a virtual machine.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs root and changes routes"]
async fn the_real_interface() {
    let net = Net::start(false).await;
    let network = crypto::random::<32>();
    let mut peer = net.device("peer", net.say(signup(crypto::seal(&keys().wrap, b"network", &network))).await, &network);
    peer.state.offer_exit = true;
    peer.save();
    peer.until("was up", |s| s.ip == Some(Ipv4Addr::new(10, 213, 0, 1))).await;
    tokio::spawn(answer_pings(peer.nic.take().unwrap()));

    let Msg::Session { token, id, .. } = net.say(login(&keys().auth, None)).await else { panic!() };
    let state = node::new_state(net.url.clone(), EMAIL.into(), id, token, network.into(), "real".into());
    let mut real = Device { dir: net.dir.join("real"), state, nic: None, task: None };
    real.save();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (dir, tun) = (real.dir.clone(), Tun::create().unwrap());
    let running = tokio::spawn(async move { node::run(dir, tun, async { drop(stopped.await) }).await.unwrap() });
    works("ping -c1 10.213.0.1").await;
    works("ping -c1 peer.rift").await;

    // 203.0.113.0/24 is for documentation: nothing on the internet answers there, so only the exit can.
    assert!(!output("ping -c1 -t2 203.0.113.9").await.0);
    real.state.exit = Some(peer.state.id);
    real.save();
    works("ping -c1 203.0.113.9").await;
    works(if cfg!(target_os = "macos") { "scutil --dns | grep 9.9.9.9" } else { "(resolvectl dns; cat /etc/resolv.conf) | grep 9.9.9.9" }).await;
    sleep(Duration::from_secs(8)).await; // the server's connection has been made anew by now
    works("ping -c1 203.0.113.9").await;
    real.state.exit = None;
    real.save();
    works("! ping -c1 -t2 203.0.113.9").await;
    works("ping -c1 peer.rift").await;

    stop.send(()).unwrap();
    running.await.unwrap();
    works("! grep rift /etc/hosts").await;
    works("! (scutil --dns; cat /etc/resolv.conf) 2>/dev/null | grep 9.9.9.9").await;
}
