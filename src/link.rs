//! The connection to the server: TLS on the web's port, then our own frames, so it gets through any network that lets
//! a browser out.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::Result;
use crate::proto::{self, Code, Frame, Msg};

pub struct Link {
    pub r: Box<dyn AsyncRead + Send + Unpin>,
    pub w: Box<dyn AsyncWrite + Send + Unpin>,
    pub addr: SocketAddr,
}

/// `https://host[:port]`, or `http://` for a test server. Gives (TLS, host, port).
pub fn parse_server(url: &str) -> Result<(bool, String, u16)> {
    let (tls, rest) = match url.split_once("://") {
        Some(("https", r)) => (true, r),
        Some(("http", r)) => (false, r),
        Some(_) => return Err("the server's address must start with https://".into()),
        None => (true, url),
    };
    let rest = rest.trim_end_matches('/');
    let default = if tls { 443 } else { 80 };
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') || h.ends_with(']') => (h, p.parse().map_err(|_| "bad port in the server's address")?),
        _ => (rest, default),
    };
    let host = host.trim_matches(['[', ']']);
    if host.is_empty() || host.contains(['/', '@', ' ', '\r', '\n']) {
        return Err("that isn't a server address, which looks like https://vpn.example.com".into());
    }
    Ok((tls, host.into(), port))
}

/// `known` keeps the addresses where the server answered, the last one first: with an exit in use, looking its name up
/// again may need the very tunnel this connection is there to set up. Not what a lookup says, which may be anything.
pub async fn connect(server: &str, known: &mut Vec<SocketAddr>) -> Result<Link> {
    let (tls, host, port) = parse_server(server)?;
    let mut all = known.clone();
    match timeout(Duration::from_secs(5), tokio::net::lookup_host((host.as_str(), port))).await {
        Ok(Ok(found)) => {
            all = merge(known, found);
        }
        Ok(Err(e)) if known.is_empty() => return Err(format!("{host}: {e}").into()),
        Err(_) if known.is_empty() => return Err(format!("{host}: looking up its address took too long").into()),
        _ => {}
    }
    let mut last: Box<dyn std::error::Error + Send + Sync> = format!("{host} has no address").into();
    for addr in all {
        match timeout(Duration::from_secs(10), open(tls, &host, addr)).await {
            Ok(Ok(link)) => {
                known.retain(|a| *a != addr);
                known.insert(0, addr);
                known.truncate(8);
                return Ok(link);
            }
            Ok(Err(e)) => last = format!("{host} ({addr}): {e}").into(),
            Err(_) => last = format!("{host} ({addr}): no answer").into(),
        }
    }
    Err(last)
}

/// The address that last worked stays first, whatever the lookup says: a local network answers those, and could push it
/// out with made-up ones.
fn merge(known: &[SocketAddr], found: impl Iterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut all: Vec<SocketAddr> = Vec::new();
    for a in known.first().copied().into_iter().chain(found).chain(known.iter().copied()) {
        if all.len() < 8 && !all.contains(&a) {
            all.push(a);
        }
    }
    all
}

async fn open(tls: bool, host: &str, addr: SocketAddr) -> Result<Link> {
    let socket = if addr.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
    if !addr.ip().is_loopback() {
        crate::tun::bypass(&socket2::SockRef::from(&socket), addr.is_ipv6());
    }
    let tcp = socket.connect(addr).await?;
    tcp.set_nodelay(true)?;
    let (mut r, mut w): (Box<dyn AsyncRead + Send + Unpin>, Box<dyn AsyncWrite + Send + Unpin>) = if tls {
        let name = rustls::pki_types::ServerName::try_from(host.to_string())?;
        let tls = tokio_rustls::TlsConnector::from(crate::crypto::tls_config(true)).connect(name, tcp).await.map_err(|e| {
            let old = "its HTTPS has no post-quantum key exchange (X25519MLKEM768), which Riftdoor requires: update its proxy or OpenSSL";
            if e.to_string().contains("HandshakeFailure") { old.into() } else { e.to_string() }
        })?;
        let (r, w) = tokio::io::split(tls);
        (Box::new(BufReader::new(r)), Box::new(w))
    } else {
        let (r, w) = tcp.into_split();
        (Box::new(BufReader::new(r)), Box::new(w))
    };
    w.write_all(format!("GET /link HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: riftdoor\r\n\r\n").as_bytes()).await?;
    w.flush().await?;
    let head = proto::read_head(&mut r).await?;
    if head.split(' ').nth(1) != Some("101") {
        return Err(format!("this isn't a Riftdoor server (it answered \"{}\")", proto::plain(head.lines().next().unwrap_or(""))).into());
    }
    Ok(Link { r, w, addr })
}

impl Link {
    pub async fn send(&mut self, m: Msg) -> Result<()> {
        proto::write(&mut self.w, &Frame::Msg(m)).await
    }

    pub async fn next(&mut self) -> Result<Msg> {
        loop {
            if let Frame::Msg(m) = timeout(Duration::from_secs(20), proto::read(&mut self.r)).await.map_err(|_| "the server didn't answer")?? {
                return Ok(m);
            }
        }
    }
}

pub enum Event {
    /// Connected and signed in; the device list follows. The server's address, for its UDP port, and all it has.
    Up(SocketAddr, Vec<SocketAddr>),
    Down(String),
    Frame(Frame),
    SignedOut(String),
    /// Not from the server: the packet that answers a phone's DNS question.
    Answer(Vec<u8>),
}

/// Each one wakes a phone's radio, but a proxy such as nginx hangs up after a silent minute.
const KEEPALIVE: Duration = Duration::from_secs(45);

/// Keeps the connection up for as long as the device runs. `kick` asks for a new one (the network changed).
pub async fn keep(
    server: String,
    token: Vec<u8>,
    mut known: Vec<SocketAddr>,
    mut out: mpsc::Receiver<Frame>,
    events: mpsc::Sender<Event>,
    kick: std::sync::Arc<tokio::sync::Notify>,
) {
    let mut wait = 1;
    loop {
        let started = Instant::now();
        let link = tokio::select! {
            l = connect(&server, &mut known) => l,
            _ = kick.notified() => {
                wait = 1;
                continue; // started on a network that is gone
            }
        };
        let why = match link {
            Ok(link) => tokio::select! {
                r = talk(link, &token, &known, &mut out, &events) => match r {
                    Ok(()) => return, // the device stopped listening, or was removed
                    Err(e) => e.to_string(),
                },
                // Not the server's fault, so no wait: a phone changes networks many times an hour.
                _ = kick.notified() => {
                    wait = 1;
                    if events.send(Event::Down("the network changed".into())).await.is_err() {
                        return;
                    }
                    continue;
                }
            },
            Err(e) => e.to_string(),
        };
        if events.send(Event::Down(why)).await.is_err() {
            return;
        }
        if started.elapsed() > Duration::from_secs(60) {
            wait = 1;
        }
        // Spread out, so a restarted server doesn't get everyone at once.
        let jitter = u64::from(crate::crypto::random::<1>()[0]) * 4 * wait;
        tokio::select! {
            _ = sleep(Duration::from_millis(wait * 500 + jitter)) => wait = (wait * 2).min(32),
            _ = kick.notified() => wait = 1,
        }
    }
}

async fn talk(link: Link, token: &[u8], known: &[SocketAddr], out: &mut mpsc::Receiver<Frame>, events: &mpsc::Sender<Event>) -> Result<()> {
    let Link { mut r, mut w, addr } = link;
    while out.try_recv().is_ok() {} // meant for the last connection
    proto::write(&mut w, &Frame::Msg(Msg::Hello { token: token.to_vec(), watch: false })).await?;
    if events.send(Event::Up(addr, known.to_vec())).await.is_err() {
        return Ok(());
    }
    let read = async {
        loop {
            // The server answers every keepalive.
            let f = timeout(Duration::from_secs(60), proto::read(&mut r)).await.map_err(|_| "the server went quiet")??;
            if let Frame::Msg(Msg::Error { code: Code::SignedOut, text }) = f {
                let _ = events.send(Event::SignedOut(text)).await;
                return Ok(());
            }
            if events.send(Event::Frame(f)).await.is_err() {
                return Ok(());
            }
        }
    };
    let write = async {
        let mut due = Instant::now() + KEEPALIVE;
        loop {
            // On time however much else is sent, since the server answers nothing else.
            let f = if due <= Instant::now() {
                due = Instant::now() + KEEPALIVE;
                Frame::Msg(Msg::Ok)
            } else {
                match timeout_at(due, out.recv()).await {
                    Ok(Some(f)) => f,
                    Ok(None) => return Ok(()),
                    Err(_) => continue,
                }
            };
            timeout(Duration::from_secs(20), proto::write(&mut w, &f)).await.map_err(|_| "the server stopped reading")??;
        }
    };
    tokio::select! { r = read => r, r = write => r }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lookup_cant_push_out_the_address_that_works() {
        let a = |n: u8| std::net::SocketAddr::from(([1, 1, 1, n], 443));
        assert_eq!(merge(&[a(1), a(2)], (10..30).map(a)), [1, 10, 11, 12, 13, 14, 15, 16].map(a));
        assert_eq!(merge(&[a(1), a(2)], [a(3), a(1)].into_iter()), [1, 3, 2].map(a));
    }

    /// A connection that only carries traffic one way must not look dead, to us or to the server.
    #[tokio::test(start_paused = true)]
    async fn keepalives_are_on_time_while_busy() {
        let ((ours, theirs), (tx, mut out)) = (tokio::io::duplex(1 << 20), mpsc::channel(1));
        let (r, w) = tokio::io::split(ours);
        let link = Link { r: Box::new(r), w: Box::new(w), addr: "127.0.0.1:1".parse().unwrap() };
        let (events, mut heard) = mpsc::channel(64);
        let device = talk(link, &[], &[], &mut out, &events);
        let busy = async {
            while tx.send(Frame::Packet(1, vec![4])).await.is_ok() {
                sleep(Duration::from_secs(20)).await;
            }
        };
        // Answers keepalives and nothing else, as the server does.
        let server = async {
            let (mut r, mut w) = tokio::io::split(theirs);
            while let Ok(f) = proto::read(&mut r).await {
                if f == Frame::Msg(Msg::Ok) {
                    proto::write(&mut w, &f).await.unwrap();
                }
            }
        };
        let hour = sleep(Duration::from_secs(3600));
        tokio::select! {
            r = device => panic!("hung up: {r:?}"),
            _ = async { tokio::join!(busy, server, async { while heard.recv().await.is_some() {} }) } => unreachable!(),
            _ = hour => {}
        }
    }

    #[tokio::test]
    async fn a_changed_network_reconnects_at_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let ((_out, frames), (events, mut heard)) = (mpsc::channel(1), mpsc::channel(64));
        let kick = std::sync::Arc::new(tokio::sync::Notify::new());
        tokio::spawn(keep(url, Vec::new(), Vec::new(), frames, events, kick.clone()));
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((mut c, _)) = listener.accept().await {
                c.write_all(b"HTTP/1.1 101 Yes\r\n\r\n").await.unwrap();
                open.push(c);
            }
        });
        assert!(matches!(heard.recv().await, Some(Event::Up(..))));
        let changes = async {
            for _ in 0..6 {
                kick.notify_one();
                assert!(matches!(heard.recv().await, Some(Event::Down(_))));
                assert!(matches!(heard.recv().await, Some(Event::Up(..))));
            }
        };
        timeout(Duration::from_secs(3), changes).await.expect("no waiting in between");
    }

    #[test]
    fn server_addresses() {
        assert_eq!(parse_server("vpn.example.com").unwrap(), (true, "vpn.example.com".into(), 443));
        assert_eq!(parse_server("https://a.b:8443/").unwrap(), (true, "a.b".into(), 8443));
        assert_eq!(parse_server("http://[::1]:80").unwrap(), (false, "::1".into(), 80));
        assert!(parse_server("ftp://a").is_err() && parse_server("https://").is_err() && parse_server("https://a/b").is_err());
    }
}
