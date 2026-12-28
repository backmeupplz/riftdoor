//! A real server and real devices in one process. Their network interfaces are socket pairs, so no test needs root;
//! tests/e2e.sh covers the interface, NAT and exits in containers.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use riftdoor::crypto::{self, PasswordKeys};
use riftdoor::link::connect;
use riftdoor::proto::{self, Code, Frame, Msg, Record};
use riftdoor::state::{self, State, Status};
use riftdoor::{dns, node, phone, server, tun::Tun};
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixDatagram;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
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
        let (dir, tun) = (self.dir.clone(), Tun::from_fd(OwnedFd::from(theirs), None).unwrap());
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
    b.send(out, a.ip(), b"back").await;
    assert_eq!(a.receive(Duration::from_secs(5)).await, Some((out, b"back".to_vec())));
    // The exit may answer for the internet, but not for another device.
    b.send(Ipv4Addr::new(10, 213, 9, 9), a.ip(), b"forged").await;
    assert_eq!(a.receive(Duration::from_secs(1)).await, None);
    // It leads to the internet, not to what is near it.
    a.send(a.ip(), Ipv4Addr::new(169, 254, 169, 254), b"secrets?").await;
    a.send(a.ip(), Ipv4Addr::new(192, 168, 1, 1), b"router?").await;
    assert_eq!(b.receive(Duration::from_secs(1)).await, None);
    // Nobody else can turn an exit off, not even by signing the device out.
    assert_eq!(net.ask(&b.state, Msg::Remove { id: a.state.id }).await, Msg::Ok);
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
    let mut d = net.device("d", net.say(login(&keys().auth, None)).await, &a.state.network);
    a.until("saw d", |s| s.devices.iter().any(|d| d.name == "d")).await;
    d.state.name = "b".into();
    d.save();
    a.until("told the two apart", |s| s.devices.iter().filter(|d| d.name.starts_with("b--")).count() == 2).await;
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

/// A phone's app: what it would do in Swift or Kotlin, through the same C functions.
struct App {
    dir: std::ffi::CString,
    running: *mut phone::Phone,
    seen: Box<Mutex<Seen>>,
}

/// What Riftdoor asked of the phone's system.
#[derive(Default)]
struct Seen {
    settings: Vec<Value>,
    nic: Option<std::os::unix::net::UnixDatagram>,
    stopped: Option<String>,
    refuse: bool,
}

unsafe fn seen<'a>(context: *mut c_void, text: *const c_char) -> (std::sync::MutexGuard<'a, Seen>, String) {
    unsafe { ((*context.cast::<Mutex<Seen>>()).lock().unwrap(), CStr::from_ptr(text).to_str().unwrap().into()) }
}

extern "C" fn configure(context: *mut c_void, settings: *const c_char) -> c_int {
    let (mut s, settings) = unsafe { seen(context, settings) };
    let (ours, theirs) = std::os::unix::net::UnixDatagram::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    s.settings.push(serde_json::from_str(&settings).unwrap());
    s.nic = Some(ours);
    if s.refuse { -1 } else { theirs.into_raw_fd() }
}

extern "C" fn stopped(context: *mut c_void, why: *const c_char) {
    let (mut s, why) = unsafe { seen(context, why) };
    s.stopped = Some(why);
}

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
    async fn configured(&self, n: usize) -> (Value, UnixDatagram) {
        self.until(|s| {
            assert!(s.settings.len() <= n, "set up once too often: {:?}", s.settings);
            (s.settings.len() == n).then(|| (s.settings[n - 1].clone(), UnixDatagram::from_std(s.nic.take().unwrap()).unwrap()))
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

impl Drop for App {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A DNS question for an address (1 for IPv4, 28 for IPv6).
fn question(name: &str, kind: u8) -> Vec<u8> {
    let labels = name.split('.').flat_map(|l| [&[l.len() as u8], l.as_bytes()].concat());
    [7, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0].into_iter().chain(labels).chain([0, 0, kind, 0, 1]).collect()
}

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
    assert_eq!(net.ask(&nas.state, Msg::Remove { id: phone.state.id }).await, Msg::Ok);
    // Not while an exit is chosen, though: without the tunnel its traffic would go out in the open.
    phone.until("was signed out", |s| s.note.contains("removed") && s.exit_problem.contains("blocked")).await;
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
    peer.until("was up", |s| s.ip.is_some()).await;
    tokio::spawn(answer_pings(peer.nic.take().unwrap()));

    let Msg::Session { token, id, .. } = net.say(login(&keys().auth, None)).await else { panic!() };
    let state = node::new_state(net.url.clone(), EMAIL.into(), id, token, network.into(), "real".into());
    let mut real = Device { dir: net.dir.join("real"), state, nic: None, task: None };
    real.save();
    // As if the server had once been there, too.
    state::remember(&real.dir, &state::Memory { servers: vec!["1.0.0.1:443".parse().unwrap()], ..Default::default() }).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (dir, tun) = (real.dir.clone(), Tun::create().unwrap());
    let running = tokio::spawn(async move { node::run(dir, tun, async { drop(stopped.await) }).await.unwrap() });
    works("ping -c1 peer.rift").await;
    works("curl -sko /dev/null -m5 https://1.1.1.1").await;

    // 203.0.113.0/24 is for documentation: nothing on the internet answers there, so only the exit can.
    assert!(!output("ping -c1 -t2 203.0.113.9").await.0);
    real.state.exit = Some(peer.key());
    real.save();
    works("ping -c1 203.0.113.9").await;
    works(if cfg!(target_os = "macos") { "scutil --dns | grep 9.9.9.9" } else { "(resolvectl dns; cat /etc/resolv.conf) | grep 9.9.9.9" }).await;
    sleep(Duration::from_secs(8)).await; // the server's connection has been made anew by now
    works("ping -c1 203.0.113.9").await;
    // The peer answers nothing but pings, so whatever this reaches, it reached in the open: by a narrower route, as a
    // hostile network hands out, or after Riftdoor is gone.
    let around = if cfg!(target_os = "macos") {
        "route -n add -host 1.1.1.1 $(route -n get default | awk '/gateway/ {print $2}')"
    } else {
        "ip route add 1.1.1.1 $(ip route show default | head -1 | cut -d' ' -f2-5)"
    };
    works(around).await;
    if cfg!(target_os = "macos") {
        works("curl -sko /dev/null -m5 --interface $(route -n get default | awk '/interface/ {print $2}') https://1.0.0.1").await;
        works("! sudo -u nobody curl -sko /dev/null -m5 --interface $(route -n get default | awk '/interface/ {print $2}') https://1.0.0.1").await;
    }
    let open = "curl -sko /dev/null -m5 https://1.1.1.1";
    assert!(!output(open).await.0, "a narrower route led around the exit");
    stop.send(()).unwrap();
    running.await.unwrap();
    assert!(!output(open).await.0, "traffic went out in the open when Riftdoor stopped");
    riftdoor::tun::leave_exit().unwrap();
    works(open).await;
    works(if cfg!(target_os = "macos") { "route -n delete -host 1.1.1.1" } else { "ip route del 1.1.1.1" }).await;
    works(open).await;

    real.state.exit = None;
    real.save();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (dir, tun) = (real.dir.clone(), Tun::create().unwrap());
    let running = tokio::spawn(async move { node::run(dir, tun, async { drop(stopped.await) }).await.unwrap() });
    works("ping -c1 peer.rift").await;
    works("! ping -c1 -t2 203.0.113.9").await;
    works(open).await;
    // What keeps other networks from our addresses comes back too, with no exit in use.
    let mac = cfg!(target_os = "macos");
    works(if mac { "pfctl -a com.apple/riftdoor -F all" } else { "iptables -F INPUT" }).await;
    works(if mac { "pfctl -a com.apple/riftdoor -s rules | grep 10.213" } else { "iptables -S INPUT | grep 10.213" }).await;
    stop.send(()).unwrap();
    running.await.unwrap();
    works("! grep rift /etc/hosts").await;
    works("! (scutil --dns; cat /etc/resolv.conf) 2>/dev/null | grep 9.9.9.9").await;
}

// ---- A dishonest server ----

/// A server that is nothing but a socket, saying whatever a dishonest one might.
struct Rogue {
    listener: tokio::net::TcpListener,
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
}

/// A device signed in to such a server.
async fn rogue(name: &str, network: &[u8]) -> (Device, Rogue) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let dir = std::env::temp_dir().join(format!("riftdoor-test-{:016x}", u64::from_be_bytes(crypto::random())));
    let state = node::new_state(url, EMAIL.into(), 1, vec![0; 32], network.into(), name.into());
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
    let (d, mut server) = rogue("victim", &crypto::random::<32>()).await;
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
    let network = crypto::random::<32>();
    let (mut d, mut server) = rogue("laptop", &network).await;
    let device = |name: &str, slot: u16| {
        let r = serde_json::to_vec(&Record { name: name.into(), key: vec![slot as u8; 32], exit: true }).unwrap();
        Msg::Peer { id: 7, slot, record: crypto::seal(&network, &proto::record_aad(7, slot), &r), online: true }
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
    let network = crypto::random::<32>();
    let (d, mut server) = rogue("laptop", &network).await;
    let device = |id: u64, slot: u16, name: &str| {
        let r = serde_json::to_vec(&Record { name: name.into(), key: crypto::random::<32>().to_vec(), exit: false }).unwrap();
        Msg::Peer { id, slot, record: crypto::seal(&network, &proto::record_aad(id, slot), &r), online: true }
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
