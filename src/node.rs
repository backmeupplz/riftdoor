//! A running device: moves packets between its network interface and the other devices, directly when it can and
//! through the server when it can't. One task owns all of it.
// ponytail: one core per device. Split sealing over threads if a server ever needs more than that gives.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use boringtun::noise::{Packet, Tunn, TunnResult, handshake::parse_handshake_anon, rate_limiter::RateLimiter};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::Result;
use crate::crypto::{self, Key, NewKey, Offer, Vault};
use crate::dns::{self, Resolver};
use crate::link::Event;
use crate::proto::{self, Code, Frame, Kept, Msg, Record, Signal, hex};
use crate::state::{self, Device, Memory, State, Status};
use crate::tun::{self, Tun};

/// How often there's something to see to while the network is in use, while only a command could change something, while
/// a phone's unused tunnels wait to expire, and on a phone after that. DESIGN.md: "Nothing runs while nothing is in use".
const TICK: Duration = Duration::from_millis(500);
const LOOK: Duration = Duration::from_secs(1);
const EXPIRE: Duration = Duration::from_secs(30);
const NEVER: Duration = Duration::from_secs(86400);
/// A peer without traffic for this long is left alone: no pings, no port kept open.
const IDLE: Duration = Duration::from_secs(120);
/// How often a pair in use makes a fresh post-quantum key.
const REKEY: Duration = Duration::from_secs(3600);
/// A new tunnel that isn't used by the other end in this time never will be.
const UNUSED: Duration = Duration::from_secs(10);
/// Direct paths are pinged this often, and given up after three misses.
const PING: Duration = Duration::from_secs(3);
/// How long a direct path that answered pings but carried nothing isn't used again.
const SHUN: Duration = Duration::from_secs(60);
/// Handshakes answered in a second before their senders have to prove their address, which costs us far less.
const HANDSHAKES: u64 = 100;
/// How often a device moves to another address because the server says its own is taken. By chance that hardly happens
/// once; without an end to it, the server could wait until the device is where it wants it.
const MOVES: u8 = 7;
/// The largest packet we make or pass on, with WireGuard's 32 bytes around it.
const BUF: usize = 2048;

struct Wg {
    tunn: Tunn,
    index: u32,
    since: Instant,
}

struct Peer {
    id: u64,
    slot: u16,
    record: Record,
    key: PublicKey,
    /// Seals signals and probes between the two of us.
    pair: Key,
    online: bool,
    /// Sent since the last (re)connection to the server.
    listed: bool,
    /// The tunnel in use, and the one a fresh key was just agreed for. The new one takes over once the other end uses
    /// it, so a key change loses nothing.
    cur: Option<Wg>,
    next: Option<Wg>,
    offer: Option<(Offer, Instant)>,
    asked: Option<Instant>,
    answered: Option<Instant>,
    waiting: VecDeque<Vec<u8>>,
    path: Path,
    last_use: Option<Instant>,
    /// Since when we've been sending with nothing coming back.
    unanswered: Option<Instant>,
    sent: u64,
    received: u64,
}

#[derive(Default)]
struct Path {
    direct: Option<(SocketAddr, Duration)>,
    last_pong: Option<Instant>,
    candidates: Vec<SocketAddr>,
    pings: HashMap<u64, (SocketAddr, Instant)>,
    /// When looking for a direct path began: eager at first, then only now and then.
    since: Option<Instant>,
    tried: Option<Instant>,
    told: Option<Instant>,
    shunned: Option<Instant>,
}

/// The ways out, apart from the peers so both can be borrowed at once.
struct Out {
    udp: UdpSocket,
    v6: bool,
    link: mpsc::Sender<Frame>,
}

struct Node {
    dir: PathBuf,
    state: State,
    tun: Tun,
    out: Out,
    key: StaticSecret,
    public: PublicKey,
    network: Key,
    /// Hides probes' senders from the networks in between.
    probe_key: Key,
    limiter: Arc<RateLimiter>,
    memory: Memory,
    connected: bool,
    note: String,
    /// What went wrong the last time the exit was set up.
    exit_error: String,
    /// And when our addresses were protected from other networks.
    unprotected: String,
    /// The last time it couldn't be.
    failed: Option<Instant>,
    /// Where the checks, on threads of their own, say whether that and the exit are still in place.
    checked: mpsc::Sender<(bool, bool)>,
    checks: mpsc::Receiver<(bool, bool)>,
    checking: bool,
    last_check: Option<Instant>,
    server_udp: Option<SocketAddr>,
    /// The last question we asked it.
    question: [u8; 8],
    /// Our address as the server sees it, and as this machine does.
    seen: Option<SocketAddr>,
    asked: Option<Instant>,
    local: Vec<SocketAddr>,
    looked: Option<Instant>,
    peers: HashMap<u64, Peer>,
    strangers: BTreeSet<u64>,
    by_index: HashMap<u32, u64>,
    next_index: u32,
    kick: Arc<Notify>,
    resolver: Resolver,
    /// For what finishes later: a phone's lookups.
    events: mpsc::Sender<Event>,
    /// The latest `state::NEW_KEY`, if it couldn't be written.
    unsaved: Option<Vec<u8>>,
    /// The server's network key isn't ours, and didn't come after ours either.
    stuck: bool,
    /// The server's reason, once it no longer knows this device.
    signed_out: Option<String>,
    /// Why this run is over, once it is.
    end: Option<String>,
    dirty: bool,
    /// `memory` has something new in it.
    learned: bool,
    last_status: Status,
    wrote: Option<Instant>,
    read: Option<Instant>,
    last_tick: Instant,
    /// When the server last said anything, by the clock that doesn't stop while the machine sleeps.
    heard: SystemTime,
}

/// What a phone's app and system tell us, where a computer is looked at every second.
pub enum News {
    /// A command has written `state.json`.
    Changed,
    /// Another network, or awake again. The network's own resolvers, if the system leaves all its lookups to us.
    Moved(Vec<SocketAddr>),
}

fn older(t: Option<Instant>, d: Duration) -> bool {
    t.is_none_or(|t| t.elapsed() > d)
}

/// Runs this device until `stop`, or until it is signed out.
pub async fn run(dir: PathBuf, tun: Tun, stop: impl Future<Output = ()>) -> Result<()> {
    run_phone(dir, tun, mpsc::unbounded_channel().1, stop).await
}

/// `run`, with a system that says what happens instead of having to be asked.
pub async fn run_phone(dir: PathBuf, tun: Tun, mut news: mpsc::UnboundedReceiver<News>, stop: impl Future<Output = ()>) -> Result<()> {
    let (state, memory) = (state::load(&dir)?, state::memory(&dir));
    let (link, frames) = mpsc::channel(1024);
    let (events_in, mut events) = mpsc::channel(1024);
    let (checked, checks) = mpsc::channel(1);
    let kick = Arc::new(Notify::new());
    let (udp, v6) = udp_socket()?;
    let network: Key = state.network[..].try_into()?;
    let key = StaticSecret::from(<Key>::try_from(&state.key[..])?);
    let mut node = Node {
        dir,
        tun,
        out: Out { udp, v6, link },
        public: PublicKey::from(&key),
        limiter: Arc::new(RateLimiter::new(&PublicKey::from(&key), HANDSHAKES)),
        key,
        network,
        probe_key: probe_key(&network),
        memory,
        connected: false,
        note: "connecting".into(),
        exit_error: String::new(),
        unprotected: String::new(),
        failed: None,
        checked,
        checks,
        checking: false,
        last_check: None,
        server_udp: None,
        question: [0; 8],
        seen: None,
        asked: None,
        local: Vec::new(),
        looked: None,
        peers: HashMap::new(),
        strangers: Default::default(),
        by_index: HashMap::new(),
        next_index: 1,
        kick,
        resolver: Resolver::default(),
        events: events_in.clone(),
        unsaved: None,
        stuck: false,
        signed_out: None,
        end: None,
        dirty: true,
        learned: false,
        last_status: Status::default(),
        wrote: None,
        read: None,
        last_tick: Instant::now(),
        heard: SystemTime::now(),
        state,
    };
    // Before anything is sent: a chosen exit holds traffic back from the first moment, server or no server.
    node.set_exit();
    if let Some(slot) = node.memory.slot {
        node.set_address(slot);
    }
    let (server, token) = (node.state.server.clone(), node.state.token.clone());
    let keeper = tokio::spawn(crate::link::keep(server, token, node.memory.servers.clone(), frames, events_in, node.kick.clone()));
    node.on_tick();
    let tick = tokio::time::sleep(TICK);
    tokio::pin!(tick);
    let (mut a, mut b) = (vec![0; 65536], vec![0; 65536]);
    tokio::pin!(stop);
    let result: Result<()> = loop {
        // What just happened may have ended a rest early.
        let due = (node.last_tick + node.rest()).into();
        if tick.deadline() != due {
            tick.as_mut().reset(due);
        }
        tokio::select! {
            r = node.tun.recv(&mut a) => {
                let mut n = match r { Ok(n) => n, Err(e) => break Err(format!("the network interface failed: {e}").into()) };
                // Whatever else is ready goes along, without a trip through the scheduler for each packet.
                for _ in 0..64 {
                    node.on_tun(&a[..n]);
                    match node.tun.try_recv(&mut a) { Ok(more) => n = more, Err(_) => break }
                }
            }
            r = node.out.udp.recv_from(&mut b) => {
                // An error here is an ICMP answer to an earlier packet: that path is dead, and its pings will show it.
                let Ok((mut n, mut from)) = r else { continue };
                for _ in 0..64 {
                    node.on_udp(&b[..n], from);
                    match node.out.udp.try_recv_from(&mut b) { Ok(more) => (n, from) = more, Err(_) => break }
                }
            }
            Some(e) = events.recv() => node.on_event(e),
            Some(n) = news.recv() => node.on_news(n),
            _ = &mut tick => {
                node.on_tick();
                if let Some(why) = node.end.take() {
                    break Err(why.into());
                }
            }
            _ = &mut stop => break Ok(()),
        }
    };
    keeper.abort();
    node.connected = false;
    node.note = match &result {
        Ok(()) => "stopped".into(),
        Err(e) => e.to_string(),
    };
    node.write_status();
    if node.state.exit.is_some() {
        eprintln!("internet traffic stays blocked, because an exit is chosen: `riftdoor exit off` lets it out in the open");
    }
    result
}

fn probe_key(network: &Key) -> Key {
    crypto::derive(network, b"", &[b"riftdoor probe"])
}

/// One socket for both IP versions, or IPv4 alone where there's no IPv6.
fn udp_socket() -> Result<(UdpSocket, bool)> {
    use socket2::{Domain, Protocol, Socket, Type};
    let make = |v6: bool| -> std::io::Result<Socket> {
        let s = Socket::new(if v6 { Domain::IPV6 } else { Domain::IPV4 }, Type::DGRAM, Some(Protocol::UDP))?;
        if v6 {
            s.set_only_v6(false)?;
        }
        s.set_nonblocking(true)?;
        let any: SocketAddr = if v6 { "[::]:0" } else { "0.0.0.0:0" }.parse().expect("an address");
        s.bind(&any.into())?;
        // Room for bursts; the system caps this at what it allows.
        let _ = (s.set_recv_buffer_size(1 << 21), s.set_send_buffer_size(1 << 21));
        tun::bypass(&(&s).into(), v6);
        Ok(s)
    };
    let (s, v6) = make(true).map(|s| (s, true)).or_else(|_| make(false).map(|s| (s, false)))?;
    Ok((UdpSocket::from_std(s.into())?, v6))
}

impl Out {
    fn udp(&self, data: &[u8], to: SocketAddr) {
        let to = match to.ip() {
            IpAddr::V4(ip) if self.v6 => SocketAddr::new(ip.to_ipv6_mapped().into(), to.port()),
            _ => to,
        };
        let _ = self.udp.try_send_to(data, to); // a full buffer or a dead path drops it, as any network may
    }

    fn wg(&self, id: u64, path: &Path, data: &[u8]) {
        match path.direct {
            Some((to, _)) => self.udp(data, to),
            None => drop(self.link.try_send(Frame::Packet(id, data.to_vec()))),
        }
    }
}

impl Node {
    fn on_event(&mut self, e: Event) {
        if matches!(e, Event::Up(..) | Event::Frame(_)) {
            self.heard = SystemTime::now();
        }
        match e {
            Event::Up(server, all) => {
                self.server_udp = Some(server);
                // What was asked on the last connection may have been lost with it.
                self.peers.values_mut().for_each(|p| (p.listed, p.asked) = (false, None));
                self.strangers.clear();
                if self.memory.servers != all {
                    self.memory.servers = all;
                    self.remember();
                    self.set_exit();
                }
            }
            Event::Down(why) => {
                self.connected = false;
                self.note = why;
            }
            // Stays up, off the network, until someone signs this device in again. A chosen exit stays chosen: whoever can
            // sign this device out mustn't be able to send its traffic out in the open.
            Event::SignedOut(why) => {
                self.connected = false;
                self.note = why.clone();
                self.signed_out = Some(why);
                self.forget_all();
            }
            Event::Frame(Frame::Packet(from, data)) => self.on_wg(&data, Err(from)),
            Event::Frame(Frame::Signal(from, sealed)) => {
                let me = self.state.id;
                if let Some(p) = self.peers.get(&from)
                    && let Some(s) = crypto::open(&p.pair, &proto::signal_aad(from, me), &sealed)
                    && let Ok(s) = serde_json::from_slice(&s)
                {
                    self.on_signal(from, s);
                }
            }
            Event::Frame(Frame::Msg(Msg::Ok)) => return, // a keepalive, mostly
            Event::Frame(Frame::Msg(m)) => self.on_msg(m),
            Event::Answer(packet) => return self.tun.send(&packet),
        }
        self.dirty = true;
    }

    fn on_news(&mut self, n: News) {
        match n {
            News::Changed => self.reload(),
            News::Moved(resolvers) => {
                self.resolver.upstream = resolvers;
                self.look(true);
            }
        }
        self.dirty = true;
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Peer { id, slot, record, online } => {
                let record = open_record(&self.network, id, slot, &record);
                let key = record.as_ref().and_then(|r| <Key>::try_from(&r.key[..]).ok());
                let key = key.map(PublicKey::from);
                let pair = key.and_then(|k| crypto::pair_key(&self.network, &self.key, &k));
                let (Some(record), Some(key), Some(pair)) = (record, key, pair) else {
                    return self.refuse(id);
                };
                // Every device has an address and a key of its own, whatever the server says.
                let same = |p: &&Peer| p.id != id && (p.slot == slot || p.key == key);
                let nowhere = !tun::for_devices(slot);
                let mine = id == self.state.id || key == self.public || Some(slot) == self.memory.slot;
                let owner = self.memory.owners.get(&slot);
                let taken = owner.is_some_and(|o| *o != hex::encode(key.as_bytes()));
                if nowhere || mine || taken || self.peers.values().any(|p| p.listed && same(&p)) {
                    return self.refuse(id);
                }
                if owner.is_none() {
                    self.memory.owners.insert(slot, hex::encode(key.as_bytes()));
                    self.learned = true;
                }
                self.strangers.remove(&id);
                let gone: Vec<_> = self.peers.values().filter(same).map(|p| p.id).collect();
                gone.into_iter().for_each(|id| self.forget(id));
                if self.peers.get(&id).is_some_and(|p| p.key != key) {
                    self.forget(id);
                }
                let p = self.peers.entry(id).or_insert_with(|| Peer {
                    id,
                    slot,
                    key,
                    pair,
                    online,
                    listed: true,
                    cur: None,
                    next: None,
                    offer: None,
                    asked: None,
                    answered: None,
                    waiting: VecDeque::new(),
                    path: Path::default(),
                    last_use: None,
                    unanswered: None,
                    sent: 0,
                    received: 0,
                    record: record.clone(),
                });
                if online && !p.online {
                    // Back from somewhere: its old address may be dead, and it won't answer what we asked before.
                    p.path = Path { since: Some(Instant::now()), ..Path::default() };
                    (p.asked, p.offer) = (None, None);
                }
                (p.slot, p.record, p.online, p.listed) = (slot, record, online, true);
                // It may have restarted and lost its end of the tunnel; a fresh key costs nothing if it hasn't.
                if online && p.cur.is_some() {
                    self.negotiate(id);
                }
            }
            Msg::NewKey { sealed } => {
                self.reload(); // or an older one from the server could take the place of one that a command left here
                self.follow(&sealed);
                self.stuck = NewKey::open(&self.state.change_key, &sealed).is_none_or(|k| k.network != self.network);
            }
            Msg::Gone { id } => {
                self.strangers.remove(&id);
                self.forget(id);
            }
            Msg::Ready { udp } => {
                let gone: Vec<_> = self.peers.values().filter(|p| !p.listed).map(|p| p.id).collect();
                gone.into_iter().for_each(|id| self.forget(id));
                if let Some(s) = &mut self.server_udp {
                    s.set_port(udp);
                }
                self.connected = true;
                self.note.clear();
                if self.stuck {
                    self.note = "the server has a network key that this device can't move on to. If you removed a lost device, first change the \
                                 password on the device you did that on. Then sign in again here"
                        .into();
                }
                self.ask_address();
                self.put();
            }
            Msg::Error { code: Code::SlotTaken, .. } => {
                if self.memory.moves == MOVES {
                    self.note =
                        "the server says every address this device picks is taken, so the others can't see it. To start over, sign out and in".into();
                    return;
                }
                self.memory.moves += 1;
                self.memory.slot = None;
                self.put();
            }
            Msg::Error { text, .. } => self.note = text,
            _ => {}
        }
    }

    /// A device the server lists, but whose entry this network's key didn't seal, or that has another one's address or key.
    /// Nothing goes to it or comes from it, but its owner should know: it's signed in to the account.
    fn refuse(&mut self, id: u64) {
        if self.strangers.len() < 100 && self.strangers.insert(id) {
            eprintln!("ignoring device {id}, which isn't one of this network");
        }
        self.forget(id);
    }

    /// Tells the server, and through it the others, who we are. The first time that's at a random address, so the server
    /// can't steer two devices to the same one by keeping quiet about the other.
    fn put(&mut self) {
        let taken = &self.memory.owners;
        let free = || (0..1000).map(|_| u16::from_be_bytes(crypto::random())).find(|s| tun::for_devices(*s) && !taken.contains_key(s));
        let Some(slot) = self.memory.slot.or_else(free) else {
            self.note = "this network has no free address left".into();
            return;
        };
        if self.memory.slot != Some(slot) {
            self.memory.slot = Some(slot);
            self.remember();
        }
        self.set_address(slot);
        if let Err(e) = self.tun.offer_exit(self.state.offer_exit) {
            self.note = format!("can't be an exit: {e}");
            eprintln!("{}", self.note);
        }
        let record = seal_record(&self.network, self.state.id, slot, &own_record(&self.state, slot, self.tun.offering_exit()));
        let _ = self.out.link.try_send(Frame::Msg(Msg::Put { slot, record }));
        self.dirty = true;
    }

    fn remember(&self) {
        if let Err(e) = state::remember(&self.dir, &self.memory) {
            eprintln!("{e}");
        }
    }

    fn set_address(&mut self, slot: u16) {
        if self.tun.address() == Some(tun::ip(slot)) {
            return;
        }
        if let Err(e) = self.tun.set_address(tun::ip(slot)) {
            self.tun_failed(&e.to_string());
        }
        self.protect();
    }

    fn protect(&mut self) {
        let error = self.tun.protect().map_or_else(|e| e.to_string(), |()| String::new());
        if !error.is_empty() && error != self.unprotected {
            eprintln!("some protection from other networks is missing: {error}");
        }
        self.failed = (!error.is_empty()).then(Instant::now);
        self.dirty |= error != self.unprotected;
        self.unprotected = error;
    }

    /// Puts what `riftdoor exit` last said into effect, or puts it back.
    fn set_exit(&mut self) {
        let port = self.out.udp.local_addr().map_or(0, |a| a.port());
        self.tun.let_out(port, &self.memory.servers);
        let error = self.tun.use_exit(self.state.exit.is_some()).map_or_else(|e| e.to_string(), |()| String::new());
        if !error.is_empty() && error != self.exit_error {
            eprintln!("exit: {error}");
        }
        if self.tun.is_phone() && !error.is_empty() {
            return self.tun_failed(&error);
        }
        self.exit_error = error;
        tun::bypass(&(&self.out.udp).into(), self.out.v6);
        self.dirty = true;
    }

    /// Moves on to a new network key. Whoever has only the old one is out from here on: every tunnel and message key goes
    /// with it, and the others have to show up again under the new one.
    fn follow(&mut self, sealed: &[u8]) -> bool {
        let Some(new) = NewKey::open(&self.state.change_key, sealed) else { return false };
        if !new.replaces(&self.network) {
            return false;
        }
        // On a full disk it still counts from now on, and is written once there is room.
        let written = state::write(&self.dir, state::NEW_KEY, sealed, 0o600);
        self.unsaved = written.is_err().then(|| sealed.into());
        (self.network, self.probe_key) = (new.network, probe_key(&new.network));
        (self.state.network, self.state.member) = (new.network.into(), new.member.into());
        self.forget_all();
        true
    }

    /// One that a command left here, so that this device doesn't depend on the server to pass on its own change.
    fn follow_file(&mut self) -> bool {
        std::fs::read(self.dir.join(state::NEW_KEY)).is_ok_and(|sealed| self.follow(&sealed))
    }

    fn forget_all(&mut self) {
        self.peers.keys().copied().collect::<Vec<_>>().into_iter().for_each(|id| self.forget(id));
    }

    fn forget(&mut self, id: u64) {
        if let Some(p) = self.peers.remove(&id) {
            for w in [p.cur, p.next].into_iter().flatten() {
                self.by_index.remove(&w.index);
            }
        }
        self.dirty = true;
    }

    // ---- Packets ----

    fn on_tun(&mut self, packet: &[u8]) {
        if self.tun.is_phone()
            && let Some(q) = dns::query(packet)
        {
            return self.on_query(&q);
        }
        self.send(packet);
    }

    /// A phone's question. Names of devices are answered here, and the others where they would be without us, or
    /// through the exit once one is in use.
    fn on_query(&mut self, q: &dns::Query) {
        let find = |name: &str| {
            let (id, _) = self.names().into_iter().find(|(_, n)| n == name)?;
            Some(tun::ip(self.peers.get(&id).map(|p| p.slot).or(self.memory.slot)?))
        };
        let answer = match dns::answer(q.body, find) {
            None => return,
            Some(dns::Answer::Here(a)) => a,
            Some(dns::Answer::Elsewhere(_)) if self.tun.using_exit() => {
                let packet = self.resolver.through_exit(q);
                return self.send(&packet);
            }
            Some(dns::Answer::Elsewhere(failure)) => match (&self.resolver.upstream[..], self.resolver.free.clone().try_acquire_owned()) {
                ([], _) => failure,
                (_, Err(_)) => return, // it will ask again
                (all, Ok(free)) => {
                    let (to, events) = (all[q.to % all.len()], self.events.clone());
                    let (asker, from, body) = (q.from, dns::resolver(q.to), q.body.to_vec());
                    tokio::spawn(async move {
                        let _free = free;
                        let a = match dns::ask(to, &body).await {
                            Ok(a) => a,
                            // The system has waited as long, and would take a late no for the answer to its next try.
                            Err(e) if e.is::<tokio::time::error::Elapsed>() => return,
                            Err(_) => failure,
                        };
                        let _ = events.send(Event::Answer(dns::packet(from, asker, &a))).await;
                    });
                    return;
                }
            },
        };
        self.tun.send(&dns::packet(dns::resolver(q.to), q.from, &answer));
    }

    fn send(&mut self, packet: &[u8]) {
        let Some((_, dst)) = ipv4(packet) else { return };
        let id = match tun::slot(dst) {
            Some(slot) => self.peers.values().find(|p| p.slot == slot).map(|p| p.id),
            None => self.exit(),
        };
        let Some(id) = id else { return };
        let rested = self.peers.get(&id).is_some_and(|p| older(p.last_use, IDLE));
        if rested {
            self.tend(id); // or this may go out with a key that expired while nothing ticked
        }
        let Some(p) = self.peers.get_mut(&id) else { return };
        if rested {
            p.path = Path { candidates: std::mem::take(&mut p.path.candidates), since: Some(Instant::now()), ..Path::default() };
        }
        p.last_use = Some(Instant::now());
        p.sent += packet.len() as u64;
        p.unanswered.get_or_insert_with(Instant::now);
        let mut buf = [0; BUF];
        if packet.len() + 32 > buf.len() {
            return; // larger than the interface's MTU
        }
        match &mut p.cur {
            Some(w) => {
                if let TunnResult::WriteToNetwork(d) = w.tunn.encapsulate(packet, &mut buf) {
                    self.out.wg(id, &p.path, d);
                }
            }
            None => {
                if p.waiting.len() == 64 {
                    p.waiting.pop_front();
                }
                p.waiting.push_back(packet.to_vec());
                self.negotiate(id);
            }
        }
        if self.peers[&id].path.told.is_none() {
            self.find_path(id);
        }
    }

    /// The device internet traffic goes through, if one is chosen and willing.
    fn exit(&self) -> Option<u64> {
        let key = self.state.exit?;
        self.peers.values().find(|p| *p.key.as_bytes() == key && p.record.exit).map(|p| p.id)
    }

    fn on_udp(&mut self, data: &[u8], from: SocketAddr) {
        let from = SocketAddr::new(from.ip().to_canonical(), from.port());
        match data.first() {
            Some(1..=4) => self.on_wg(data, Ok(from)),
            Some(&proto::PROBE) => self.on_probe(&data[1..], from),
            Some(&proto::YOUARE) if self.server_udp == Some(from) && data.get(1..9) == Some(&self.question) => {
                let seen = data.get(9..).and_then(|a| std::str::from_utf8(a).ok()?.parse().ok());
                if seen.is_some() && self.seen != seen {
                    self.seen = seen;
                    self.tell_all();
                }
            }
            _ => {}
        }
    }

    /// A WireGuard packet, from an address or through the server from a device's id. That only says where to answer: the
    /// packet itself proves who sent it.
    fn on_wg(&mut self, data: &[u8], from: Result<SocketAddr, u64>) {
        // A tunnel may answer with a packet that waited for it, so there must be room for the largest.
        let mut buf = vec![0; data.len().max(BUF) + 32];
        let source = from.map_or_else(|id| IpAddr::V6(u128::from(id).into()), |a| a.ip());
        let limiter = self.limiter.clone();
        limiter.reset_count(); // once a second at most
        // Cheap checks first: finding out who made a handshake costs a Diffie-Hellman.
        let packet = match limiter.verify_packet(Some(source), data, &mut buf) {
            Ok(p) => p,
            Err(TunnResult::WriteToNetwork(cookie)) => match from {
                Ok(to) => return self.out.udp(cookie, to),
                Err(id) => return drop(self.out.link.try_send(Frame::Packet(id, cookie.to_vec()))),
            },
            Err(_) => return,
        };
        let (id, is_next, confirms) = match packet {
            Packet::HandshakeInit(init) => {
                let Ok(h) = parse_handshake_anon(&self.key, &self.public, &init) else { return };
                let Some(p) = self.peers.values().find(|p| *p.key.as_bytes() == h.peer_static_public) else { return };
                (p.id, p.next.is_some(), false)
            }
            Packet::HandshakeResponse(p) => self.whose(p.receiver_idx, true),
            Packet::PacketCookieReply(p) => self.whose(p.receiver_idx, false),
            Packet::PacketData(p) => self.whose(p.receiver_idx, true),
        };
        if data[0] != 4 {
            self.tend(id); // a tunnel only knows the time from its last tick, and would date the new key by that
        }
        let me = self.memory.slot.map(tun::ip);
        let (exit, offering) = (self.exit() == Some(id), self.tun.offering_exit());
        let Some(p) = self.peers.get_mut(&id) else { return };
        let Some(w) = (if is_next { &mut p.next } else { &mut p.cur }) else { return };
        let mut input = data;
        loop {
            match w.tunn.decapsulate(Some(source), input, &mut buf) {
                TunnResult::WriteToNetwork(d) => {
                    self.out.wg(id, &p.path, d);
                    input = &[]; // it may have more to send
                    continue;
                }
                TunnResult::WriteToTunnelV4(packet, src) => {
                    let Some((_, dst)) = ipv4(packet) else { return };
                    let from_it = src == tun::ip(p.slot);
                    let to_me = Some(dst) == me && (from_it || (exit && on_the_internet(src)));
                    let through_me = offering && from_it && on_the_internet(dst);
                    if to_me || through_me {
                        match self.resolver.from_exit(packet) {
                            Some(answer) => self.tun.send(&answer),
                            None => self.tun.send(packet),
                        }
                        p.received += packet.len() as u64;
                        if older(p.last_use, IDLE) {
                            p.path.since = Some(Instant::now());
                        }
                        p.last_use = Some(Instant::now());
                    }
                }
                TunnResult::Err(_) => return,
                TunnResult::Done | TunnResult::WriteToTunnelV6(..) => {}
            }
            break;
        }
        p.unanswered = None;
        if is_next && confirms {
            let old = std::mem::replace(&mut p.cur, p.next.take());
            p.offer = None;
            if let Some(old) = old {
                self.by_index.remove(&old.index);
            }
            let waiting = std::mem::take(&mut p.waiting);
            for packet in waiting {
                if let Some(w) = &mut p.cur
                    && let TunnResult::WriteToNetwork(d) = w.tunn.encapsulate(&packet, &mut buf)
                {
                    self.out.wg(id, &p.path, d);
                }
            }
        }
    }

    /// Whose tunnel a receiver index belongs to, and whether it's the one not in use yet.
    fn whose(&self, index: u32, confirms: bool) -> (u64, bool, bool) {
        let id = self.by_index.get(&(index >> 8)).copied().unwrap_or_default();
        let next = self.peers.get(&id).and_then(|p| p.next.as_ref()).is_some_and(|w| w.index == index >> 8);
        (id, next, confirms)
    }

    // ---- Keys ----

    /// Starts agreeing on a key with a peer, unless that's under way.
    fn negotiate(&mut self, id: u64) {
        let me = self.state.id;
        let Some(p) = self.peers.get_mut(&id).filter(|p| p.online && p.next.is_none()) else { return };
        if !older(p.asked, Duration::from_secs(3)) {
            return;
        }
        p.asked = Some(Instant::now());
        if me > id {
            return self.signal(id, &Signal::Want);
        }
        let offer = Offer::default();
        let key = offer.public.clone();
        p.offer = Some((offer, Instant::now()));
        self.signal(id, &Signal::Offer { key });
    }

    fn signal(&self, to: u64, s: &Signal) {
        let Some(p) = self.peers.get(&to) else { return };
        let s = serde_json::to_vec(s).expect("a signal serializes");
        let _ = self.out.link.try_send(Frame::Signal(to, crypto::seal(&p.pair, &proto::signal_aad(self.state.id, to), &s)));
    }

    fn on_signal(&mut self, from: u64, s: Signal) {
        let me = self.state.id;
        let Some(p) = self.peers.get_mut(&from) else { return };
        match s {
            Signal::Want if me < from => self.negotiate(from),
            // One that is played again would replace a key that is about to be used.
            Signal::Offer { key } if me > from && older(p.answered, TICK) => {
                p.answered = Some(Instant::now());
                if let Some((ct, psk)) = crypto::answer(&self.network, (from, me), &key) {
                    self.new_tunnel(from, psk);
                    self.signal(from, &Signal::Answer { ct });
                }
            }
            Signal::Answer { ct } if me < from => {
                let Some(psk) = p.offer.take().and_then(|(o, _)| o.finish(&self.network, (me, from), &ct)) else { return };
                self.new_tunnel(from, psk);
                let p = self.peers.get_mut(&from).expect("looked up above");
                let mut buf = [0; BUF];
                if let Some(w) = &mut p.next
                    && let TunnResult::WriteToNetwork(d) = w.tunn.format_handshake_initiation(&mut buf, false)
                {
                    self.out.wg(from, &p.path, d);
                }
            }
            Signal::Addrs { addrs } => {
                p.path.candidates = addrs.into_iter().filter(usable).take(16).collect();
                if p.path.direct.is_none() {
                    self.ping_all(from);
                }
                if older(self.peers[&from].path.told, Duration::from_secs(5)) {
                    self.tell(from);
                }
            }
            _ => {}
        }
    }

    fn new_tunnel(&mut self, id: u64, psk: Key) {
        let Some(p) = self.peers.get_mut(&id) else { return };
        while self.by_index.contains_key(&self.next_index) {
            self.next_index = (self.next_index + 1) & 0xff_ffff; // WireGuard keeps the low byte of the 32 for itself
        }
        let index = self.next_index;
        self.by_index.insert(index, id);
        let tunn = Tunn::new(self.key.clone(), p.key, Some(psk), None, index, Some(self.limiter.clone()));
        if let Some(old) = p.next.replace(Wg { tunn, index, since: Instant::now() }) {
            self.by_index.remove(&old.index);
        }
    }

    // ---- Direct paths ----

    fn ask_address(&mut self) {
        self.asked = Some(Instant::now());
        if let Some(server) = self.server_udp {
            self.question = crypto::random();
            let mut q = [0; 64];
            q[0] = proto::WHOAMI;
            q[1..9].copy_from_slice(&self.question);
            self.out.udp(&q, server);
        }
    }

    /// Sends the peer the addresses we may be reached at.
    fn tell(&mut self, id: u64) {
        let addrs = self.local.iter().chain(&self.seen).copied().collect();
        self.signal(id, &Signal::Addrs { addrs });
        if let Some(p) = self.peers.get_mut(&id) {
            p.path.told = Some(Instant::now());
        }
    }

    fn tell_all(&mut self) {
        let active: Vec<_> = self.peers.values().filter(|p| !older(p.last_use, IDLE)).map(|p| p.id).collect();
        active.into_iter().for_each(|id| self.tell(id));
    }

    fn find_path(&mut self, id: u64) {
        self.tell(id);
        self.ping_all(id);
    }

    fn ping_all(&mut self, id: u64) {
        let Some(p) = self.peers.get_mut(&id) else { return };
        p.path.tried = Some(Instant::now());
        for to in p.path.candidates.clone() {
            self.ping(id, to);
        }
    }

    fn ping(&mut self, id: u64, to: SocketAddr) {
        let nonce = u64::from_be_bytes(crypto::random());
        if let Some(p) = self.peers.get_mut(&id) {
            p.path.pings.insert(nonce, (to, Instant::now()));
            self.probe(0, id, nonce, to);
        }
    }

    /// Sealed twice: inside for this pair, so that no other device can send it; outside for the network, around the id
    /// that says which pair.
    fn probe(&self, kind: u8, id: u64, nonce: u64, to: SocketAddr) {
        let (Some(p), me) = (self.peers.get(&id), self.state.id) else { return };
        let inner = crypto::seal(&p.pair, &proto::probe_aad(me, id), &[&[kind][..], &nonce.to_be_bytes()].concat());
        let outer = crypto::seal(&self.probe_key, b"", &[&me.to_be_bytes()[..], &inner].concat());
        self.out.udp(&[&[proto::PROBE], &outer[..]].concat(), to);
    }

    fn on_probe(&mut self, sealed: &[u8], from: SocketAddr) {
        let Some(outer) = crypto::open(&self.probe_key, b"", sealed) else { return };
        let Some((id, inner)) = outer.split_first_chunk().map(|(id, inner)| (u64::from_be_bytes(*id), inner)) else { return };
        let Some(p) = self.peers.get_mut(&id) else { return };
        let Some(body) = crypto::open(&p.pair, &proto::probe_aad(id, self.state.id), inner) else { return };
        let Some((kind, nonce)) = body.split_first().and_then(|(k, n)| Some((*k, u64::from_be_bytes(n.try_into().ok()?)))) else { return };
        if kind == 0 {
            let known = p.path.candidates.contains(&from);
            // It got through to us from an address nobody told us of: its NAT opened a new port. Try that way back.
            if !known && p.path.direct.is_none() && p.path.candidates.len() < 32 {
                p.path.candidates.push(from);
                self.ping(id, from);
            }
            return self.probe(1, id, nonce, from);
        }
        let Some((_, at)) = p.path.pings.remove(&nonce).filter(|(to, _)| *to == from) else { return };
        if !older(p.path.shunned, SHUN) {
            return;
        }
        let rtt = at.elapsed();
        match &mut p.path.direct {
            Some((addr, best)) if *addr == from => *best = (*best * 3 + rtt) / 4,
            // Another path has to be clearly faster, or two alike would flip back and forth.
            Some((_, best)) if rtt + Duration::from_millis(1) > *best * 7 / 10 => return,
            d => {
                *d = Some((from, rtt));
                self.dirty = true;
            }
        }
        p.path.last_pong = Some(Instant::now());
    }

    // ---- Upkeep ----

    /// Whether anything goes to or from the other devices.
    fn in_use(&self) -> bool {
        self.peers.values().any(|p| !older(p.last_use, IDLE))
    }

    /// How long after a tick the next one is due.
    fn rest(&self) -> Duration {
        if self.dirty || self.in_use() || self.peers.values().any(|p| p.next.is_some()) {
            TICK
        } else if !self.tun.is_phone() {
            LOOK
        } else if self.peers.values().any(|p| p.cur.is_some()) {
            EXPIRE
        } else {
            NEVER
        }
    }

    fn on_tick(&mut self) {
        self.last_tick = Instant::now();
        // Asleep until now: the server has hung up on us, whatever our end of the connection says.
        let slept = self.connected && self.heard.elapsed().is_ok_and(|t| t > crate::server::SILENCE);
        if slept || older(self.looked, Duration::from_secs(5)) {
            self.look(slept);
        }
        if self.in_use() && older(self.asked, Duration::from_secs(20)) {
            self.ask_address(); // keeps the port open in our NAT too
        }
        if !self.tun.is_phone() && older(self.read, LOOK) {
            self.read = Some(Instant::now());
            self.reload();
        }
        self.route();
        // A phone's app takes it from here, but not while that would let traffic out.
        if self.tun.is_phone()
            && self.state.exit.is_none()
            && let Some(why) = &self.signed_out
        {
            self.end = Some(why.clone());
        }
        // Another program may have undone it: a network manager, a firewall, another VPN.
        if !self.tun.is_phone() && !self.checking && older(self.last_check, Duration::from_secs(5)) {
            self.last_check = Some(Instant::now());
            let (check, tell) = (self.tun.check(), self.checked.clone());
            self.checking = std::thread::Builder::new().spawn(move || tell.try_send(check())).is_ok();
        }
        while let Ok((ours, exit)) = self.checks.try_recv() {
            self.checking = false;
            // What can't be done now is tried again every minute.
            if (!ours && self.failed.is_none()) || self.failed.is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
                eprintln!("setting up the protection from other networks again");
                self.protect();
            }
            if self.tun.using_exit() && (!exit || !self.exit_error.is_empty()) {
                if self.exit_error.is_empty() {
                    eprintln!("setting up the exit again: something else undid it");
                }
                self.set_exit();
            }
        }
        if std::mem::take(&mut self.learned) {
            self.remember();
        }
        self.peers.keys().copied().collect::<Vec<_>>().into_iter().for_each(|id| self.tend(id));
        if self.dirty || older(self.wrote, Duration::from_secs(3)) {
            (self.dirty, self.wrote) = (false, Some(Instant::now()));
            let names = self.names();
            let slot = |id: &u64| self.peers.get(id).map(|p| p.slot).or(self.memory.slot);
            let mut hosts: Vec<_> = names.iter().filter_map(|(id, n)| Some((tun::ip(slot(id)?), n.clone()))).collect();
            // A name that two devices want leads nowhere, rather than to whatever a DNS server says.
            let nobody: BTreeSet<_> = names.values().filter_map(|n| Some((tun::ip(0), n.split_once("--")?.0.into()))).collect();
            hosts.extend(nobody);
            self.tun.set_names(&hosts);
            self.write_status();
        }
    }

    /// Sees whether this is another network, or knows that it is. Every path starts over then, and the server's
    /// connection with them.
    fn look(&mut self, mut moved: bool) {
        let (first, local) = (self.looked.replace(Instant::now()).is_none(), self.local_addresses());
        moved |= local != self.local;
        if !moved {
            return;
        }
        if !first {
            if std::mem::take(&mut self.connected) {
                self.note = "the network changed".into();
            }
            self.kick.notify_one();
            self.peers.values_mut().for_each(|p| p.path.direct = None);
        }
        tun::bypass(&(&self.out.udp).into(), self.out.v6);
        self.local = local;
        self.ask_address();
        self.tell_all();
    }

    fn tend(&mut self, id: u64) {
        let Some(p) = self.peers.get_mut(&id) else { return };
        let mut buf = [0; BUF];
        for slot in [&mut p.cur, &mut p.next] {
            let Some(w) = slot else { continue };
            match w.tunn.update_timers(&mut buf) {
                TunnResult::WriteToNetwork(d) => self.out.wg(id, &p.path, d),
                TunnResult::Err(boringtun::noise::errors::WireGuardError::ConnectionExpired) => {
                    self.by_index.remove(&w.index);
                    *slot = None;
                }
                _ => {}
            }
        }
        if let Some(w) = p.next.take_if(|w| w.since.elapsed() > UNUSED) {
            self.by_index.remove(&w.index);
        }
        p.path.pings.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(10));
        if older(p.last_use, IDLE) {
            self.dirty |= p.last_use.take().is_some(); // its path is no longer worth showing
            p.waiting.clear();
            p.path.direct = None;
            return;
        }
        let stale = p.cur.as_ref().is_some_and(|w| w.since.elapsed() > REKEY);
        // Sending into silence: the other end may have lost its tunnel. A live one says something every 10 seconds.
        let silent = p.unanswered.is_some_and(|t| t.elapsed() > Duration::from_secs(15));
        let negotiate = stale || silent || (p.cur.is_none() && !p.waiting.is_empty());
        let mut ping = None;
        let mut look = false;
        if let Some((addr, _)) = p.path.direct {
            if silent {
                // Pings come back but traffic doesn't: whoever is on that path is choosing what gets through.
                p.path.direct = None;
                p.path.shunned = Some(Instant::now());
                self.dirty = true;
            } else if older(p.path.last_pong, PING * 3) {
                p.path.direct = None;
                p.path.since = Some(Instant::now());
                self.dirty = true;
            } else if older(p.path.last_pong, PING) {
                ping = Some(addr);
            }
        }
        let eager = p.path.since.is_some_and(|t| t.elapsed() < Duration::from_secs(20));
        if p.path.direct.is_none() || older(p.path.tried, Duration::from_secs(60)) {
            look = older(p.path.tried, if eager { Duration::from_secs(1) } else { Duration::from_secs(30) });
        }
        let tell = look && older(p.path.told, if eager { Duration::from_secs(5) } else { Duration::from_secs(30) });
        if negotiate {
            self.negotiate(id);
        }
        if let Some(addr) = ping {
            self.ping(id, addr);
        }
        if tell {
            self.tell(id);
        }
        if look {
            self.ping_all(id);
        }
    }

    /// Picks up what a command changed.
    fn reload(&mut self) {
        match state::load(&self.dir) {
            Ok(mut new) if new.id == self.state.id => {
                self.state.change_key.clone_from(&new.change_key);
                if new.network != self.state.network && self.follow_file() {
                    self.kick.notify_one(); // to hear of the others again
                }
                // Ours is the latest, even if it couldn't be written.
                (new.network, new.member) = (self.state.network.clone(), self.state.member.clone());
                if new != self.state {
                    let told = (&new.name, new.offer_exit) != (&self.state.name, self.state.offer_exit);
                    self.state = new;
                    if told && self.connected {
                        self.put();
                    }
                    self.dirty = true;
                }
            }
            // Another login, or a logout: what was chosen before goes with it. The service manager restarts us.
            Ok(new) => {
                self.state.exit = new.exit;
                self.end = Some("this device signed in again, so starting over".into());
            }
            Err(_) if matches!(self.dir.join("state.json").try_exists(), Ok(false)) => {
                self.state.exit = None;
                self.end = Some("this device signed out".into());
            }
            Err(_) => {} // on Windows someone else may have it open; damaged, the last one stands
        }
        self.unsaved.take_if(|k| state::write(&self.dir, state::NEW_KEY, k, 0o600).is_ok());
    }

    fn tun_failed(&mut self, why: &str) {
        eprintln!("{why}");
        (self.note, self.dirty) = (why.into(), true);
        // A phone's system took its permission back, or gave the tunnel to another app. Its app has to ask again.
        if self.tun.is_phone() {
            self.end = Some(why.into());
        }
    }

    /// On from the moment it's chosen until `riftdoor exit off`, whether or not the exit and the server are there.
    fn route(&mut self) {
        if self.end.is_none() && self.state.exit.is_some() != self.tun.using_exit() {
            self.set_exit();
            if !self.tun.is_phone() {
                self.kick.notify_one(); // the server's connection too, which a phone's system keeps outside anyway
            }
        }
    }

    /// The addresses this machine sends from, found by asking the system for a route; nothing is sent.
    // ponytail: only the main interface of each IP version. List them all if a second LAN ever needs a direct path.
    fn local_addresses(&self) -> Vec<SocketAddr> {
        let Ok(port) = self.out.udp.local_addr().map(|a| a.port()) else { return Vec::new() };
        let far = ["9.9.9.9:53", "[2620:fe::fe]:53"].into_iter().filter_map(|a| a.parse().ok()).chain(self.server_udp);
        let mut found: Vec<SocketAddr> = Vec::new();
        for to in far {
            let any = if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
            let Ok(s) = std::net::UdpSocket::bind(any) else { continue };
            if !to.ip().is_loopback() {
                tun::bypass(&(&s).into(), to.is_ipv6());
            }
            if s.connect(to).is_ok()
                && let Ok(a) = s.local_addr()
            {
                let a = SocketAddr::new(a.ip(), port);
                if usable(&a) && !found.contains(&a) {
                    found.push(a);
                }
            }
        }
        found
    }

    fn names(&self) -> BTreeMap<u64, String> {
        let me = (self.state.id, clean_name(&self.state.name), self.memory.slot.unwrap_or_default());
        unique_names(self.peers.values().map(|p| (p.id, clean_name(&p.record.name), p.slot)).chain([me]).collect())
    }

    /// Why the exit that was chosen isn't carrying traffic, if one was and it isn't.
    fn exit_problem(&self) -> String {
        if self.state.exit.is_none() {
            return String::new();
        }
        if !self.exit_error.is_empty() {
            return format!("the exit can't be used, and traffic may be going out in the open: {}", self.exit_error);
        }
        if self.exit().is_none_or(|id| !self.peers[&id].online) {
            return "the exit is away, so internet traffic is blocked until it's back, or until `riftdoor exit off`".into();
        }
        String::new()
    }

    fn write_status(&mut self) {
        // After a logout, nothing about the network stays behind.
        if matches!(self.dir.join("state.json").try_exists(), Ok(false)) {
            return;
        }
        let (names, exit_problem) = (self.names(), self.exit_problem());
        let mut devices: Vec<_> = self
            .peers
            .values()
            .map(|p| Device {
                id: p.id,
                key: p.key.to_bytes(),
                name: names[&p.id].clone(),
                ip: tun::ip(p.slot),
                online: p.online,
                exit: p.record.exit,
                using_exit: self.state.exit == Some(p.key.to_bytes()) && exit_problem.is_empty(),
                path: match (&p.path.direct, &p.cur) {
                    (Some((_, rtt)), Some(_)) => format!("direct {:.1} ms", rtt.as_secs_f64() * 1000.0),
                    (None, Some(_)) if !older(p.last_use, IDLE) => "relay".into(),
                    _ => String::new(),
                },
                sent: p.sent,
                received: p.received,
            })
            .collect();
        devices.sort_by_key(|d| d.ip);
        let status = Status {
            connected: self.connected,
            signed_out: self.signed_out.is_some(),
            name: names[&self.state.id].clone(),
            ip: self.memory.slot.map(tun::ip),
            note: self.note.clone(),
            network: fingerprint(&self.network),
            exit_problem,
            unprotected: self.unprotected.clone(),
            // With another network key than the rest, it's this device that is out of place.
            strangers: if self.stuck { vec![] } else { self.strangers.iter().copied().collect() },
            devices,
        };
        if status != self.last_status {
            let body = serde_json::to_vec(&status).expect("a status serializes");
            match state::write(&self.dir, "status.json", &body, 0o644) {
                Ok(()) => self.last_status = status,
                Err(e) => eprintln!("{e}"), // on Windows, someone may be reading it right now
            }
        }
    }
}

/// Source and destination of an IPv4 packet.
fn ipv4(p: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let at = |i: usize| <[u8; 4]>::try_from(&p[i..i + 4]).map(Ipv4Addr::from).ok();
    (p.len() >= 20 && p[0] >> 4 == 4).then(|| Some((at(12)?, at(16)?)))?
}

/// What an exit passes on. Not its own local network, nor what only it should reach, such as a cloud provider's metadata
/// service at 169.254.169.254.
fn on_the_internet(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = ip.is_private() || ip.is_loopback() || ip.is_link_local() || a == 0 || a >= 224;
    !special && !matches!((a, b, c), (100, 64..=127, _) | (192, 0, 0) | (198, 18..=19, _))
}

/// Not an address inside a tunnel, ours or Tailscale's: a path through those would go in circles.
fn usable(a: &SocketAddr) -> bool {
    match a.ip() {
        IpAddr::V4(ip) => {
            tun::slot(ip).is_none()
                && !(ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
        }
        IpAddr::V6(ip) => !ip.is_unspecified() && !ip.is_multicast() && !ip.is_unicast_link_local() && ip.segments()[..3] != [0xfd7a, 0x115c, 0xa1e0],
    }
}

pub fn clean_name(name: &str) -> String {
    let dashed: String =
        name.trim_end_matches(".local").chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let words: Vec<_> = dashed.split('-').filter(|w| !w.is_empty()).collect();
    let name: String = words.join("-").chars().take(40).collect();
    if name.is_empty() { "device".into() } else { name.trim_end_matches('-').into() }
}

/// A name of its own for every device. Where two chose the same, neither gets it: each has the end of its address behind
/// it, which `clean_name` never gives, so nobody can take another's name by choosing it.
fn unique_names(all: Vec<(u64, String, u16)>) -> BTreeMap<u64, String> {
    let same = |name: &String| all.iter().filter(|(_, n, _)| n == name).count() > 1;
    all.iter().map(|(id, n, slot)| (*id, if same(n) { format!("{n}--{}-{}", slot >> 8, slot & 255) } else { n.clone() })).collect()
}

/// Makes the keys of a device that just signed in.
pub fn new_state(server: String, email: String, id: u64, token: Vec<u8>, vault: &Vault, name: String) -> State {
    let (key, network) = (crypto::random::<32>().to_vec(), vault.network.to_vec());
    let mut s = State { server, email, id, token, network, key, change_key: vec![], member: vec![], name, offer_exit: false, exit: None };
    enroll(&mut s, vault);
    s
}

/// Gives this device its own keys from the vault.
fn enroll(s: &mut State, vault: &Vault) {
    let device = public_key(s);
    (s.change_key, s.member) = (vault.change_key(s.id, &device).into(), vault.member_key(s.id, &device).into());
}

fn public_key(s: &State) -> Vec<u8> {
    let key: Key = s.key[..].try_into().expect("checked when loaded");
    PublicKey::from(&StaticSecret::from(key)).as_bytes().to_vec()
}

fn own_record(s: &State, slot: u16, exit: bool) -> Record {
    let r = Record { name: s.name.clone(), key: public_key(s), exit, proof: vec![] };
    Record { proof: if s.member.is_empty() { vec![] } else { r.proof(&s.member, s.id, slot) }, ..r }
}

fn seal_record(network: &Key, id: u64, slot: u16, r: &Record) -> Vec<u8> {
    crypto::seal(network, &proto::record_aad(id, slot), &serde_json::to_vec(r).expect("a record serializes"))
}

fn open_record(network: &Key, id: u64, slot: u16, sealed: &[u8]) -> Option<Record> {
    serde_json::from_slice(&crypto::open(network, &proto::record_aad(id, slot), sealed)?).ok()
}

/// Who a new network key goes to.
pub struct Change {
    pub vault: Vault,
    pub devices: Vec<Kept>,
    /// The new key for this device itself.
    pub own: Vec<u8>,
    /// Names: of the other devices that get it, and of those that can't prove who they are, which have to sign in again.
    /// The one to remove is in the second list too if it can't, unless its id was given: it may not be the one it says it is.
    pub kept: Vec<String>,
    pub lost: Vec<String>,
}

/// Makes a new network key for this device, at address `slot`, and the others in `list` (what the server sends at first),
/// except the one that `gone` is the name, address or id of. `s` gets the keys here that a device from before 0.2 lacks.
pub fn change_network_key(s: &mut State, slot: u16, vault: &Vault, list: &[Msg], gone: Option<&str>) -> Result<Change> {
    let new = vault.next();
    // The server could send an old vault, to have us give a removed device the next key as well.
    if !new.replaces(&s.network) {
        return Err("the server sent an older network key than this device has, so nothing was changed".into());
    }
    enroll(s, vault);
    let mut others = BTreeMap::new();
    for m in list {
        if let Msg::Peer { id, slot, record, .. } = m
            && *id != s.id
        {
            others.insert(*id, (*slot, open_record(&vault.network, *id, *slot, record)));
        }
    }
    // One that can't be read goes by its id, as in the warning that `riftdoor status` has about it.
    let names = others.iter().map(|(id, (slot, r))| (*id, r.as_ref().map_or_else(|| id.to_string(), |r| clean_name(&r.name)), *slot));
    let names = unique_names(names.chain([(s.id, clean_name(&s.name), slot)]).collect());
    let gone = gone.map(|g| g.trim_end_matches(".rift").to_lowercase());
    let mut target = None;
    if let Some(gone) = &gone {
        let is_it = |id: &u64, slot: u16| names[id] == *gone || tun::ip(slot).to_string() == *gone || id.to_string() == *gone;
        let found: Vec<u64> = others.iter().filter(|(id, (slot, _))| is_it(id, *slot)).map(|(id, _)| *id).collect();
        let [id] = found[..] else {
            let all: Vec<_> = others.keys().map(|id| &*names[id]).collect();
            return Err(format!("there's no one other device called {gone}, only: {}", all.join(", ")).into());
        };
        target = Some(id);
    }
    let keep = |id, slot, record: &Record| {
        let proof = record.proof(&new.member_key(id, &record.key), id, slot);
        let record = Record { proof, ..record.clone() };
        Kept { id, record: seal_record(&new.network, id, slot, &record), key: new.seal_to(id, &record.key) }
    };
    let me = keep(s.id, slot, &own_record(s, slot, s.offer_exit));
    let (own, mut devices, mut kept, mut lost) = (me.key.clone(), vec![me], vec![], vec![]);
    for (id, (slot, record)) in others {
        // The network key opened the record, but a device that was removed before could know that too, from one that is
        // being removed now. The proof takes a key that it was never given.
        let proven = record.filter(|r| r.proof == r.proof(&vault.member_key(id, &r.key), id, slot));
        match proven {
            Some(_) if target == Some(id) => {}
            Some(r) => {
                devices.push(keep(id, slot, &r));
                kept.push(names[&id].clone());
            }
            None if gone == Some(id.to_string()) => {} // nothing it says about itself was gone by
            None => lost.push(names[&id].clone()),
        }
    }
    Ok(Change { vault: new, devices, own, kept, lost })
}

/// For `status`: enough of the network key to compare two devices by eye.
pub fn fingerprint(network: &[u8]) -> String {
    hex::encode(&crypto::sha256(&[b"riftdoor fingerprint", network])[..4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_clean() {
        assert_eq!(clean_name("Nikita’s MacBook Pro.local"), "nikita-s-macbook-pro");
        assert_eq!(clean_name("日本"), "device");
    }

    #[test]
    fn packets_that_arent_ipv4_have_no_address() {
        assert!(ipv4(&[0x60; 40]).is_none() && ipv4(&[0x45; 19]).is_none());
        let mut p = [0x45; 20];
        p[12..20].copy_from_slice(&[10, 0, 0, 1, 10, 0, 0, 2]);
        assert_eq!(ipv4(&p), Some((Ipv4Addr::new(10, 0, 0, 1), Ipv4Addr::new(10, 0, 0, 2))));
    }

    #[test]
    fn exits_lead_to_the_internet_only() {
        for a in ["1.1.1.1", "100.63.0.1", "100.128.0.1", "172.32.0.1", "198.17.0.1", "223.0.0.1"] {
            assert!(on_the_internet(a.parse().unwrap()), "{a}");
        }
        for a in [
            "10.213.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "127.0.0.1",
            "169.254.169.254",
            "100.100.1.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!on_the_internet(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn tunnels_are_no_paths() {
        assert!(!usable(&"100.100.1.1:1".parse().unwrap()) && !usable(&"10.213.0.1:1".parse().unwrap()));
        assert!(usable(&"192.168.1.2:1".parse().unwrap()) && usable(&"100.20.1.1:1".parse().unwrap()));
    }
}
