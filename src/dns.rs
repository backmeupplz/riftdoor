//! Names inside the tunnel, for phones: they have no hosts file, so their system sends its DNS questions to an address
//! that only exists here. Only what those need of DNS: one question per packet, over UDP.
// ponytail: no DNS over TCP, so an answer too long for one packet is lost. Phones ask for addresses, which fit.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::Semaphore;

use crate::{Result, tun};

/// Where a phone sends its questions: the last addresses of the network, which no device takes. Two, so that the system
/// itself turns to the second when the resolver behind the first doesn't answer.
pub const SLOTS: [u16; 2] = [0xfffe, 0xfffd];
const PATIENCE: Duration = Duration::from_secs(5);

/// A question from this phone, as its interface gave it to us.
pub struct Query<'a> {
    pub from: SocketAddrV4,
    /// Which of `SLOTS` it was for.
    pub to: usize,
    pub body: &'a [u8],
}

pub struct Resolver {
    /// The network's own resolvers. Empty where the system asks us for `.rift` alone.
    pub upstream: Vec<SocketAddr>,
    /// Questions on their way through the exit, by port and id, and the resolver each was for.
    asked: HashMap<(u16, u16), (usize, Instant)>,
    /// Bounds the sockets open for lookups.
    pub free: Arc<Semaphore>,
}

impl Default for Resolver {
    fn default() -> Self {
        Resolver { upstream: Vec::new(), asked: HashMap::new(), free: Arc::new(Semaphore::new(64)) }
    }
}

impl Resolver {
    /// The question as a packet for a public resolver, to go through the exit like any other.
    pub fn through_exit(&mut self, q: &Query) -> Vec<u8> {
        self.asked.retain(|_, (_, at)| at.elapsed() < PATIENCE * 2);
        self.asked.insert((q.from.port(), id(q.body)), (q.to, Instant::now()));
        packet(q.from, SocketAddrV4::new(tun::DNS[q.to], 53), q.body)
    }

    /// The answer to such a question, as if from where the system sent it. None for any other packet.
    pub fn from_exit(&mut self, p: &[u8]) -> Option<Vec<u8>> {
        if self.asked.is_empty() {
            return None;
        }
        let (src, dst, body) = udp(p)?;
        let key = (dst.port(), id(body));
        let (to, _) = *self.asked.get(&key).filter(|(to, _)| src == SocketAddrV4::new(tun::DNS[*to], 53))?;
        self.asked.remove(&key);
        Some(packet(resolver(to), dst, body))
    }
}

pub fn resolver(n: usize) -> SocketAddrV4 {
    SocketAddrV4::new(tun::ip(SLOTS[n]), 53)
}

fn id(body: &[u8]) -> u16 {
    u16::from_be_bytes([body[0], body[1]]) // `udp` gives no body shorter than a DNS header
}

/// The question in a packet from the interface, if it is one for us.
pub fn query(p: &[u8]) -> Option<Query<'_>> {
    let (from, to, body) = udp(p)?;
    let to = (0..SLOTS.len()).find(|&n| resolver(n) == to)?;
    Some(Query { from, to, body })
}

/// Source, destination and body of an IPv4 UDP packet that is whole and long enough for DNS.
fn udp(p: &[u8]) -> Option<(SocketAddrV4, SocketAddrV4, &[u8])> {
    let word = |i: usize| Some(u16::from_be_bytes([*p.get(i)?, *p.get(i + 1)?]));
    let head = usize::from(p.first()? & 15) * 4;
    if p[0] >> 4 != 4 || head < 20 || *p.get(9)? != 17 || word(6)? & 0x3fff != 0 {
        return None;
    }
    let end = head + usize::from(word(head + 4)?);
    let ip = |i: usize| <[u8; 4]>::try_from(p.get(i..i + 4)?).ok().map(Ipv4Addr::from);
    let body = p.get(head + 8..end).filter(|b| b.len() >= 12)?;
    Some((SocketAddrV4::new(ip(12)?, word(head)?), SocketAddrV4::new(ip(16)?, word(head + 2)?), body))
}

pub fn packet(from: SocketAddrV4, to: SocketAddrV4, body: &[u8]) -> Vec<u8> {
    let len = (8 + body.len()) as u16; // bodies come from packets, which are shorter
    let mut p = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0];
    p[2..4].copy_from_slice(&(20 + len).to_be_bytes());
    p.extend(from.ip().octets());
    p.extend(to.ip().octets());
    let sum = checksum(&p, 0);
    p[10..12].copy_from_slice(&sum.to_be_bytes());
    p.extend([from.port(), to.port(), len, 0].into_iter().flat_map(u16::to_be_bytes));
    p.extend(body);
    // The UDP one covers the addresses too. Zero would mean there is none.
    let sum = checksum(&p[12..], 17 + u32::from(len));
    p[26..28].copy_from_slice(&if sum == 0 { 0xffff } else { sum }.to_be_bytes());
    p
}

fn checksum(b: &[u8], start: u32) -> u16 {
    let mut sum = b.chunks(2).fold(start, |s, c| s + (u32::from(c[0]) << 8 | u32::from(*c.get(1).unwrap_or(&0))));
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !sum as u16
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Here(Vec<u8>),
    /// Not a name of ours, so someone else's to answer. With "try again later", for when nobody does: phones ignore
    /// one that doesn't repeat the question.
    Elsewhere(Vec<u8>),
}

/// Answers a question about a `.rift` name, which must never leave the device. None for what isn't a question.
pub fn answer(q: &[u8], find: impl Fn(&str) -> Option<Ipv4Addr>) -> Option<Answer> {
    let (flags, count) = (u16::from_be_bytes([q[2], q[3]]), u16::from_be_bytes([q[4], q[5]]));
    if flags & 0xf800 != 0 || count != 1 {
        return None;
    }
    let (mut name, mut at) = (Vec::new(), 12);
    loop {
        let len = usize::from(*q.get(at)?);
        at += 1;
        match len {
            0 => break,
            1..64 => name.push(String::from_utf8_lossy(q.get(at..at + len)?).to_lowercase()),
            _ => return None, // compressed, which a question has nothing for
        }
        at += len;
    }
    let kind = u16::from_be_bytes([*q.get(at)?, *q.get(at + 1)?]);
    let question = q.get(12..at + 4)?;
    let name: Vec<&str> = name.iter().map(String::as_str).collect();
    const A: u16 = 1;
    let (code, ip) = match name[..] {
        [name, "rift"] => match find(name) {
            Some(ip) => (0, (kind == A).then_some(ip)), // it has no other records, such as an IPv6 address
            None => (3, None),
        },
        [.., "rift"] => (3, None),
        // "Do you know an encrypted resolver to ask instead?" Those wouldn't know our names, and would be told them.
        [.., "resolver", "arpa"] => (0, None),
        _ => return Some(Answer::Elsewhere(reply(q, question, 2, None))),
    };
    Some(Answer::Here(reply(q, question, code, ip)))
}

fn reply(q: &[u8], question: &[u8], code: u8, ip: Option<Ipv4Addr>) -> Vec<u8> {
    // An answer, with authority, to whatever recursion was asked for, which is available.
    let mut r = vec![q[0], q[1], 0x84 | (q[2] & 1), 0x80 | code, 0, 1, 0, u8::from(ip.is_some()), 0, 0, 0, 0];
    r.extend(question);
    if let Some(ip) = ip {
        r.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]); // the name in the question, an address, for a minute
        r.extend(ip.octets());
    }
    r
}

/// Passes a question on to one of the network's own resolvers, outside the tunnel, from a port of its own.
pub async fn ask(to: SocketAddr, q: &[u8]) -> Result<Vec<u8>> {
    let any: SocketAddr = if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse()?;
    let socket = UdpSocket::bind(any).await?;
    if !to.ip().is_loopback() {
        tun::bypass(&(&socket).into(), to.is_ipv6());
    }
    socket.connect(to).await?;
    socket.send(q).await?;
    let mut buf = vec![0; 4096];
    tokio::time::timeout(PATIENCE, async {
        loop {
            let n = socket.recv(&mut buf).await?;
            if n >= 12 && buf[..2] == q[..2] {
                buf.truncate(n);
                return Ok(buf);
            }
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(name: &str, kind: u8) -> Vec<u8> {
        let mut q = vec![7, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for l in name.split('.') {
            q.push(l.len() as u8);
            q.extend(l.bytes());
        }
        q.extend([0, 0, kind, 0, 1]);
        q
    }

    #[test]
    fn answers_our_names_only() {
        let nas = Ipv4Addr::new(10, 213, 0, 1);
        let ask = |name: &str, kind| answer(&question(name, kind), |n| (n == "nas").then_some(nas)).unwrap();
        let here = |name: &str, kind| match ask(name, kind) {
            Answer::Here(r) => (r[3] & 15, r[7], r),
            Answer::Elsewhere(_) => panic!("{name} went elsewhere"),
        };
        let (code, answers, r) = here("NAS.rift", 1);
        assert_eq!((code, answers, &r[..2], &r[r.len() - 4..]), (0, 1, &[7, 9][..], &nas.octets()[..]));
        assert_eq!(r[12..26], question("NAS.rift", 1)[12..], "the question comes back as it was asked");
        assert!(matches!(here("nas.rift", 28), (0, 0, _)), "it has no IPv6 address, but it exists");
        assert!(matches!(here("nope.rift", 1), (3, 0, _)) && matches!(here("a.nas.rift", 1), (3, 0, _)) && matches!(here("rift", 1), (3, 0, _)));
        assert!(matches!(here("_dns.resolver.arpa", 64), (0, 0, _)));
        assert!(matches!(ask("nas.rift.com", 1), Answer::Elsewhere(_)));
        let mut later = question("example.com", 1);
        (later[2], later[3]) = (0x85, 0x82);
        assert_eq!(ask("example.com", 1), Answer::Elsewhere(later), "the same question, and a code");
    }

    #[test]
    fn nothing_malformed_gets_further() {
        let q = question("nas.rift", 1);
        for n in 12..q.len() {
            assert_eq!(answer(&q[..n], |_| None), None);
        }
        let changed = |i: usize, b: u8| {
            let mut q = q.clone();
            q[i] = b;
            answer(&q, |_| None)
        };
        assert_eq!((changed(2, 0x81), changed(5, 2), changed(12, 0xc0)), (None, None, None), "a reply, two questions, a pointer");
        let p = packet("10.213.0.1:5".parse().unwrap(), resolver(0), &q);
        for n in 0..p.len() {
            assert!(query(&p[..n]).is_none());
        }
        assert!(query(&p).is_some());
    }

    #[test]
    fn packets_check_out() {
        for body in [&[1; 12][..], &[255; 13]] {
            let (from, to) = ("10.213.0.1:5353".parse().unwrap(), resolver(1));
            let p = packet(from, to, body);
            assert_eq!(udp(&p), Some((from, to, body)));
            assert_eq!((checksum(&p[..20], 0), checksum(&p[12..], 17 + 8 + body.len() as u32)), (0, 0));
        }
    }

    #[test]
    fn the_exits_answers_come_from_where_the_system_asked() {
        let (me, q, mut r) = ("10.213.0.1:5353".parse().unwrap(), question("example.com", 1), Resolver::default());
        let out = r.through_exit(&query(&packet(me, resolver(1), &q)).unwrap());
        let (from, to, body) = udp(&out).unwrap();
        assert_eq!((from, to, body), (me, SocketAddrV4::new(tun::DNS[1], 53), &q[..]));
        let theirs = packet(to, from, body);
        assert!(r.from_exit(&packet(SocketAddrV4::new(tun::DNS[0], 53), from, body)).is_none(), "another resolver");
        assert_eq!(udp(&r.from_exit(&theirs).unwrap()).unwrap(), (resolver(1), me, &q[..]));
        assert!(r.from_exit(&theirs).is_none(), "only what was asked, and once");
    }
}
