//! The network interface, and everything done to the machine around it: address, routes, firewall, names and DNS. All of
//! it is undone when the `Tun` is dropped, except what keeps traffic from leaving in the open while an exit is chosen. On
//! a phone the system does it, and only gets told what.
#![cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Command, Stdio};

#[cfg(unix)]
use serde::Serialize;
#[cfg(unix)]
use tokio::io::unix::AsyncFd;

use crate::Result;
#[cfg(windows)]
use crate::windows as sys;

/// Everyone's devices live in 10.213.0.0/16. Not 100.64.0.0/10, so Riftdoor and Tailscale can run side by side.
#[cfg(unix)]
const NET: &str = "10.213.0.0/16";
pub const MTU: usize = 1280;
/// The resolvers used through an exit, so lookups don't stay on the local network.
pub const DNS: [Ipv4Addr; 2] = [Ipv4Addr::new(9, 9, 9, 9), Ipv4Addr::new(1, 1, 1, 1)];

pub fn ip(slot: u16) -> Ipv4Addr {
    let [a, b] = slot.to_be_bytes();
    Ipv4Addr::new(10, 213, a, b)
}

/// The slot behind one of our addresses.
pub fn slot(ip: Ipv4Addr) -> Option<u16> {
    let [a, b, c, d] = ip.octets();
    ([a, b] == [10, 213]).then(|| u16::from_be_bytes([c, d]))
}

/// Whether a device may have it. Not the first, where names that two devices want lead, nor the last, where a phone's system
/// sends its DNS questions.
pub fn for_devices(slot: u16) -> bool {
    (1..crate::dns::SLOTS[1]).contains(&slot)
}

/// What the system has been asked for.
#[derive(Clone, Default)]
pub(crate) struct Want {
    pub address: Option<Ipv4Addr>,
    pub offering: bool,
    pub using: bool,
    /// Our own ways out while an exit is in use: the UDP socket's port, and the server's addresses.
    pub port: u16,
    pub servers: Vec<SocketAddr>,
}

/// What a phone's system is to set up. The include/riftdoor.h that apps are written against explains each.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Settings {
    pub addresses: Vec<String>,
    pub routes: Vec<String>,
    pub dns: Vec<Ipv4Addr>,
    pub match_domains: Vec<String>,
    pub mtu: usize,
}

#[cfg(unix)]
impl Settings {
    fn new(ip: Ipv4Addr, exit: bool) -> Settings {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (ip, net) = (format!("{ip}/32"), NET.to_string());
        // With an exit, IPv6 comes into the tunnel too, where it ends, so it can't leak. It needs an address for that.
        let (addresses, routes) = if exit { (list(&[&ip, "fd72:6966:7464::1/128"]), list(&["0.0.0.0/0", "::/0"])) } else { (vec![ip], vec![net]) };
        let match_domains = list(&[if exit { "" } else { "rift" }]);
        Settings { addresses, routes, dns: crate::dns::SLOTS.map(self::ip).into(), match_domains, mtu: MTU }
    }
}

/// Has a phone's system set its tunnel up anew, and gives the interface to use from now on.
#[cfg(unix)]
pub type Configure = Box<dyn FnMut(&Settings) -> Result<OwnedFd> + Send + Sync>;

pub struct Tun {
    nic: Nic,
    /// None when something else set the interface up: a phone's system, or a test.
    name: Option<String>,
    #[cfg(unix)]
    phone: Option<Configure>,
    want: Want,
}

impl Tun {
    pub fn create() -> Result<Tun> {
        let (nic, name) = sys::open().map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => format!("making a network interface: {e} ({})", crate::state::AS_ROOT),
            _ => format!("can't make a network interface: {e}"),
        })?;
        #[cfg(unix)]
        return Self::from_fd(nic, Some(name));
        #[cfg(windows)]
        Ok(Tun { nic, name: Some(name), want: Want::default() })
    }

    #[cfg(unix)]
    pub fn from_fd(fd: OwnedFd, name: Option<String>) -> Result<Tun> {
        Ok(Tun { nic: Nic::new(fd)?, name, phone: None, want: Want::default() })
    }

    #[cfg(unix)]
    pub fn phone(configure: Configure) -> Tun {
        Tun { nic: Nic { fd: None, header: false }, name: None, phone: Some(configure), want: Want::default() }
    }

    /// For tests, which have no interface.
    #[cfg(windows)]
    pub fn from_socket(socket: tokio::net::UdpSocket) -> Tun {
        Tun { nic: Nic::Socket(socket), name: None, want: Want::default() }
    }

    pub fn is_phone(&self) -> bool {
        #[cfg(unix)]
        return self.phone.is_some();
        #[cfg(windows)]
        false
    }

    pub async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.nic.recv(buf).await
    }

    pub fn try_recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.nic.try_recv(buf)
    }

    /// Hands an IPv4 packet to the system. A full queue drops it, as a network would.
    pub fn send(&self, packet: &[u8]) {
        self.nic.send(packet);
    }

    pub fn set_address(&mut self, ip: Ipv4Addr) -> Result<()> {
        // Setting the same one again would take the routes through the interface down with the old one.
        if self.want.address == Some(ip) {
            return Ok(());
        }
        self.configure(ip, self.want.using)?;
        self.want.address = Some(ip);
        let Some(n) = &self.name else { return Ok(()) };
        if let Err(e) = sys::set_address(n, ip) {
            self.want.address = None;
            return Err(e);
        }
        if self.want.using { sys::use_exit(n, &self.want) } else { Ok(()) }
    }

    pub fn address(&self) -> Option<Ipv4Addr> {
        self.want.address
    }

    /// Has a phone's system set everything up at once, the exit included.
    fn configure(&mut self, ip: Ipv4Addr, exit: bool) -> Result<()> {
        #[cfg(unix)]
        if let Some(configure) = &mut self.phone {
            self.nic = Nic::new(configure(&Settings::new(ip, exit))?)?;
        }
        #[cfg(windows)]
        let _ = (ip, exit);
        Ok(())
    }

    /// Keeps our addresses ours: no other network this machine is on can use them, take them over or reach us at them. Can
    /// be called again to repair what something else undid.
    pub fn protect(&self) -> Result<()> {
        self.name.as_ref().filter(|_| self.want.address.is_some()).map_or(Ok(()), |n| sys::protect(n, &self.want))
    }

    /// Looks whether what `protect` and `use_exit` set up is still there, one answer for each. Takes a moment, so it's for
    /// another thread.
    pub fn check(&self) -> impl FnOnce() -> (bool, bool) + Send + 'static {
        let (name, want) = (self.name.clone(), self.want.clone());
        move || {
            let Some(n) = name else { return (true, true) };
            (want.address.is_none() || sys::protected(&n, &want), !want.using || sys::exit_holds(&n, &want))
        }
    }

    /// Lets the network's other devices reach the internet through this one.
    pub fn offer_exit(&mut self, on: bool) -> Result<()> {
        if self.want.offering == on {
            return Ok(());
        }
        self.want.offering = on;
        let done = self.name.as_ref().map_or(Ok(()), |n| sys::offer_exit(n, &self.want));
        if done.is_err() {
            self.want.offering = false;
        }
        done
    }

    pub fn offering_exit(&self) -> bool {
        self.want.offering
    }

    /// Sends this device's internet traffic into the interface, and lets none out another way: not before there is an
    /// address, not when the interface is gone, not until this is turned off. Private addresses on the local network
    /// stay reachable. Can be called again to repair what something else undid, which a phone's system never needs.
    pub fn use_exit(&mut self, on: bool) -> Result<()> {
        if self.want.using != on
            && let Some(ip) = self.want.address
        {
            self.configure(ip, on)?;
        }
        self.want.using = on;
        let Some(n) = &self.name else { return Ok(()) };
        if on { sys::use_exit(n, &self.want) } else { sys::leave_exit(Some((n, &self.want))) }
    }

    pub fn using_exit(&self) -> bool {
        self.want.using
    }

    /// What of ours may go around the exit, from the next `use_exit` on.
    pub fn let_out(&mut self, port: u16, servers: &[SocketAddr]) {
        (self.want.port, self.want.servers) = (port, servers.to_vec());
    }

    /// Gives the devices their `<name>.rift` names, in the hosts file every computer already reads. Phones have
    /// dns.rs instead.
    pub fn set_names(&self, names: &[(Ipv4Addr, String)]) {
        if self.name.is_some() {
            write_names(names);
        }
    }
}

impl Drop for Tun {
    fn drop(&mut self) {
        self.set_names(&[]);
        self.want.offering = false;
        if let Some(n) = &self.name {
            sys::close(n, &self.want);
        }
    }
}

/// Lets traffic out in the open again. For commands: the running device may be gone, or do the same a moment later.
pub fn leave_exit() -> Result<()> {
    sys::leave_exit(None)
}

/// Blocks traffic before there is an interface to send it to, for the time between the machine's start and ours.
pub fn block() -> Result<()> {
    sys::use_exit("", &Want { using: true, ..Want::default() })
}

#[cfg(windows)]
use sys::Nic;

#[cfg(unix)]
struct Nic {
    /// None until a phone's system has made the interface, which takes an address.
    fd: Option<AsyncFd<OwnedFd>>,
    /// Apple's systems put a 4-byte address family in front of every packet.
    header: bool,
}

#[cfg(unix)]
impl Nic {
    fn new(fd: OwnedFd) -> Result<Nic> {
        // Apple's interfaces are sockets connected to the system itself, unlike the ones in tests.
        #[cfg(target_vendor = "apple")]
        let header = socket2::SockRef::from(&fd).peer_addr().is_ok_and(|a| i32::from(a.family()) == libc::AF_SYSTEM);
        #[cfg(not(target_vendor = "apple"))]
        let header = false;
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        // SAFETY: the AsyncFd owns the descriptor, which stays the same and open for as long as it lives.
        Ok(Nic { fd: Some(unsafe { AsyncFd::register(fd)? }), header })
    }

    async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(fd) = &self.fd else { return std::future::pending().await };
        loop {
            let mut ready = fd.readable().await?;
            if let Ok(r) = ready.try_io(|_| self.try_recv(buf)) {
                return r;
            }
        }
    }

    fn try_recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(fd) = &self.fd else { return Err(io::ErrorKind::WouldBlock.into()) };
        let mut family = [0u8; 4];
        let parts = [
            libc::iovec { iov_base: family.as_mut_ptr() as *mut _, iov_len: 4 },
            libc::iovec { iov_base: buf.as_mut_ptr() as *mut _, iov_len: buf.len() },
        ];
        let (parts, skip) = if self.header { (&parts[..], 4) } else { (&parts[1..], 0) };
        let n = unsafe { libc::readv(fd.as_raw_fd(), parts.as_ptr(), parts.len() as i32) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok((n as usize).saturating_sub(skip)) }
    }

    fn send(&self, packet: &[u8]) {
        let Some(fd) = &self.fd else { return };
        let family = (libc::AF_INET as u32).to_be_bytes();
        let parts = [
            libc::iovec { iov_base: family.as_ptr() as *mut _, iov_len: 4 },
            libc::iovec { iov_base: packet.as_ptr() as *mut _, iov_len: packet.len() },
        ];
        let parts = if self.header { &parts[..] } else { &parts[1..] };
        unsafe { libc::writev(fd.as_raw_fd(), parts.as_ptr(), parts.len() as i32) };
    }
}

const BEGIN: &str = "# riftdoor begin";
const END: &str = "# riftdoor end";

fn write_names(names: &[(Ipv4Addr, String)]) {
    #[cfg(unix)]
    let path = std::path::Path::new("/etc/hosts");
    #[cfg(windows)]
    let path = &sys::system32().join("drivers\\etc\\hosts");
    let Ok(old) = std::fs::read(path) else { return };
    let new = with_names(&old, names);
    // In place: the file may be a mount of its own (containers), which can't be replaced.
    if new != old
        && let Err(e) = std::fs::write(path, new)
    {
        eprintln!("{}: {e}", path.display());
    }
}

/// In bytes, since a hosts file may be in any encoding, and with the line ends it has.
fn with_names(hosts: &[u8], names: &[(Ipv4Addr, String)]) -> Vec<u8> {
    let (mut out, mut ours) = (Vec::new(), false);
    let end = if hosts.windows(2).any(|w| w == b"\r\n") { "\r\n" } else { "\n" };
    for line in hosts.split_inclusive(|&b| b == b'\n') {
        let text = line.trim_ascii_end();
        ours |= text == BEGIN.as_bytes();
        if !ours {
            out.extend(line);
            if !line.ends_with(b"\n") {
                out.extend(end.as_bytes());
            }
        }
        ours &= text != END.as_bytes();
    }
    if !names.is_empty() {
        let lines: String = names.iter().map(|(ip, n)| format!("{ip} {n}.rift{end}")).collect();
        out.extend(format!("{BEGIN}{end}{lines}{END}{end}").bytes());
    }
    out
}

/// Keeps one of our own sockets out of the tunnel. Call it again whenever an exit is turned on or off, or the machine
/// changes networks.
pub fn bypass(socket: &socket2::SockRef<'_>, v6: bool) {
    sys::bypass(socket, v6);
}

pub(crate) fn output(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into());
    }
    let why = [out.stderr, out.stdout].concat(); // Windows' tools say it on the second one
    let why = String::from_utf8_lossy(&why);
    Err(format!("{program} {}: {}", args.join(" "), why.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed")).into())
}

#[cfg(unix)]
fn run(command: &str) -> Result<()> {
    let words: Vec<_> = command.split(' ').collect();
    output(words[0], &words[1..]).map(drop)
}

/// Runs every command, whatever the others do, and gives the first failure. What is there already is fine.
#[cfg(unix)]
fn all(commands: &[String]) -> Result<()> {
    let mut failed = commands.iter().filter_map(|c| run(c).err()).filter(|e| !e.to_string().contains("File exists")).collect::<Vec<_>>();
    if failed.is_empty() { Ok(()) } else { Err(failed.remove(0)) }
}

/// For taking down what may not be there.
#[cfg(unix)]
fn quietly(commands: &[String]) {
    let _ = all(commands);
}

/// The kernel only forwards for everyone or for no one, so what we turn on is turned off again: a note says that it was us.
/// Not if something else that needs it came along since: containers and virtual machines, which bring a bridge.
#[cfg(unix)]
fn forwarding(on: bool, enabled: bool, bridged: bool, set: impl Fn(bool) -> Result<()>) -> Result<()> {
    let note = crate::state::dir().join("forwarding");
    if on && !enabled {
        crate::state::write(&crate::state::dir(), "forwarding", b"", 0o600)?;
        return set(true);
    }
    if !on && std::fs::remove_file(&note).is_ok() && !bridged {
        return set(false);
    }
    Ok(())
}

#[cfg(unix)]
fn pipe(program: &str, args: &[&str], input: &str) -> Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    io::Write::write_all(&mut child.stdin.take().expect("piped"), input.as_bytes())?;
    let out = child.wait_with_output()?;
    if out.status.success() { Ok(()) } else { Err(format!("{program}: {}", String::from_utf8_lossy(&out.stderr).trim()).into()) }
}

/// A phone's system does all of this itself (`Tun::phone`).
#[cfg(any(target_os = "ios", target_os = "android"))]
mod sys {
    use super::*;

    pub fn open() -> io::Result<(OwnedFd, String)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn set_address(_: &str, _: Ipv4Addr) -> Result<()> {
        Ok(())
    }

    pub fn protect(_: &str, _: &Want) -> Result<()> {
        Ok(())
    }

    pub fn protected(_: &str, _: &Want) -> bool {
        true
    }

    pub fn offer_exit(_: &str, _: &Want) -> Result<()> {
        Ok(())
    }

    pub fn use_exit(_: &str, _: &Want) -> Result<()> {
        Ok(())
    }

    pub fn leave_exit(_: Option<(&str, &Want)>) -> Result<()> {
        Ok(())
    }

    pub fn exit_holds(_: &str, _: &Want) -> bool {
        true
    }

    pub fn close(_: &str, _: &Want) {}

    pub fn bypass(_: &socket2::SockRef<'_>, _: bool) {}
}

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::os::fd::FromRawFd;

    const NAME: &str = "rift0";
    const MARK: u32 = 0x7269;
    /// Our routing table. Below 256, which is all busybox knows.
    const TABLE: u32 = 213;
    /// Rules are tried in the order of these numbers. The first keeps our network's addresses ours; the rest are the exit's.
    const OURS: u32 = 5099;
    const FIRST: u32 = 5100;
    const PAST: u32 = 5115;
    const RESOLV: &str = "/etc/resolv.conf";
    const FORWARD: &str = "/proc/sys/net/ipv4/ip_forward";

    pub fn open() -> io::Result<(OwnedFd, String)> {
        unsafe {
            let fd = libc::open(c"/dev/net/tun".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut req: libc::ifreq = std::mem::zeroed();
            for (to, from) in req.ifr_name.iter_mut().zip(NAME.bytes()) {
                *to = from as _;
            }
            req.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as i16;
            if libc::ioctl(fd.as_raw_fd(), libc::TUNSETIFF as _, &req) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((fd, NAME.into()))
        }
    }

    pub fn set_address(name: &str, ip: Ipv4Addr) -> Result<()> {
        run(&format!("ip addr flush dev {name}"))?;
        run(&format!("ip addr add {ip}/16 dev {name}"))?;
        run(&format!("ip link set {name} mtu {MTU} up"))
    }

    /// Our network's addresses lead to us or nowhere.
    fn claim() -> [String; 2] {
        [format!("ip -4 route add unreachable {NET} metric 9999 table {TABLE}"), format!("ip -4 rule add pref {OURS} to {NET} table {TABLE}")]
    }

    /// Our rule goes before the main table, where a local network could claim some of our addresses with a narrower route.
    pub fn protect(name: &str, want: &Want) -> Result<()> {
        let ours = all(&claim()).and(run(&format!("ip -4 route replace {NET} dev {name} table {TABLE}")));
        // This clears what a run that was killed left behind, too.
        offer_exit(name, want).and(ours)
    }

    pub fn protected(name: &str, want: &Want) -> bool {
        let routes = output("ip", &["-4", "route", "show", "table", &TABLE.to_string()]).unwrap_or_default();
        let rules = output("ip", &["-4", "rule"]).unwrap_or_default();
        routes.contains(&format!("unreachable {NET}"))
            && routes.contains(&format!("{NET} dev {name}"))
            && rules.lines().any(|l| l.starts_with(&format!("{OURS}:")))
            && firewall_holds(want.offering)
            && (!want.offering || std::fs::read_to_string(FORWARD).is_ok_and(|f| f.trim() == "1"))
    }

    /// Nobody but our devices may use our addresses, whichever way they come in; and nobody may come in through an exit,
    /// only answers. The first two are for every device, the rest for one that offers an exit. Each goes in above the one
    /// before.
    fn chains() -> [String; 6] {
        [
            format!("INPUT ! -i {NAME} -d {NET} -m addrtype ! --src-type LOCAL -j DROP"),
            format!("INPUT ! -i {NAME} -s {NET} -m addrtype ! --src-type LOCAL -j DROP"),
            format!("POSTROUTING -t nat -s {NET} ! -o {NAME} -j MASQUERADE"),
            format!("FORWARD -o {NAME} -j DROP"),
            format!("FORWARD -i {NAME} -s {NET} -j ACCEPT"),
            format!("FORWARD -o {NAME} -d {NET} -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"),
        ]
    }

    fn iptables(what: &str, chains: &[String]) -> Result<()> {
        all(&chains.iter().map(|c| format!("iptables -w {what} {c}")).collect::<Vec<_>>())
    }

    fn has_iptables() -> bool {
        run("iptables -w -S FORWARD").is_ok()
    }

    fn firewall_holds(offering: bool) -> bool {
        if has_iptables() {
            return iptables("-C", &chains()[..if offering { 6 } else { 2 }]).is_ok();
        }
        let table = output("nft", &["list", "table", "ip", "riftdoor"]).unwrap_or_default();
        table.matches("fib saddr").count() == 2 && (!offering || (table.contains("masquerade") && table.contains("chain forward")))
    }

    /// By iptables, or nft where there is none.
    fn firewall(offering: bool) -> Result<()> {
        if has_iptables() {
            let _ = iptables("-D", &chains());
            return iptables("-I", &chains()[..if offering { 6 } else { 2 }]);
        }
        let exit = format!(
            "chain forward {{ type filter hook forward priority 0; oifname \"{NAME}\" ct state != {{ established, related }} drop; }}
             chain post {{ type nat hook postrouting priority 100; ip saddr {NET} oifname != \"{NAME}\" masquerade; }}"
        );
        let table = format!(
            "table ip riftdoor\ndelete table ip riftdoor\ntable ip riftdoor {{
             chain input {{ type filter hook input priority 0;
               iifname != \"{NAME}\" ip daddr {NET} fib saddr type != local drop
               iifname != \"{NAME}\" ip saddr {NET} fib saddr type != local drop
             }}
             {} }}\n",
            if offering { &exit } else { "" }
        );
        pipe("nft", &["-f", "-"], &table).map_err(|e| format!("this needs iptables or nft: {e}").into())
    }

    pub fn offer_exit(_: &str, want: &Want) -> Result<()> {
        firewall(want.offering)?;
        let enabled = std::fs::read_to_string(FORWARD)?.trim() == "1"; // in a container it may only be read
        let bridged = std::fs::read_dir("/sys/class/net")?.flatten().any(|n| n.path().join("bridge").exists());
        forwarding(want.offering, enabled, bridged, |on| {
            std::fs::write(FORWARD, if on { "1" } else { "0" }).map_err(|e| format!("can't turn IP forwarding on or off: {e}").into())
        })
    }

    fn versions() -> &'static [&'static str] {
        if std::path::Path::new("/proc/net/if_inet6").exists() { &["-4", "-6"] } else { &["-4"] }
    }

    /// Everything goes by our table, with three exceptions: our own marked sockets; private addresses that the main table
    /// has a route for, such as the local network; and never lookups, even to those. Only private ones, because a local
    /// network can hand out routes for any address it likes.
    fn rules(v: &str) -> Vec<String> {
        let private: &[&str] =
            if v == "-4" { &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16"] } else { &["fe80::/10", "fc00::/7"] };
        let mut rules = vec![format!("fwmark {MARK} goto {PAST}")];
        rules.extend(["udp", "tcp"].map(|p| format!("ipproto {p} dport 53 table {TABLE}")));
        rules.extend(private.iter().map(|p| format!("to {p} table main suppress_prefixlength 0")));
        rules.push(format!("table {TABLE}"));
        rules
    }

    /// The table's default is the tunnel. Below it is a route to nowhere, which is all there is for IPv6, and all that's
    /// left when the interface goes.
    pub fn use_exit(name: &str, want: &Want) -> Result<()> {
        let mut commands = claim().to_vec();
        for v in versions() {
            commands.push(format!("ip {v} route add unreachable default metric 9999 table {TABLE}"));
            commands.push(format!("ip {v} rule add pref {PAST} nop"));
            commands.extend(rules(v).iter().zip(FIRST..).map(|(r, n)| format!("ip {v} rule add pref {n} {r}")));
        }
        all(&commands).map_err(|e| format!("this needs iproute2 (busybox isn't enough): {e}"))?;
        let path = "/proc/sys/net/ipv4/conf/all/src_valid_mark"; // or a strict rp_filter drops what the server answers
        if std::fs::read_to_string(path).is_ok_and(|v| v.trim() != "1") {
            let _ = std::fs::write(path, "1");
        }
        if want.address.is_none() {
            return Ok(());
        }
        run(&format!("ip -4 route replace default dev {name} table {TABLE}"))?;
        resolve_through(name)
    }

    fn our_resolv() -> String {
        DNS.iter().map(|d| format!("nameserver {d}\n")).collect()
    }

    /// Whether lookups go to systemd-resolved, which `resolvectl` can direct.
    fn resolved() -> bool {
        let text = std::fs::read_to_string(RESOLV).unwrap_or_default();
        let mut servers = text.lines().filter_map(|l| l.strip_prefix("nameserver ")).map(str::trim).peekable();
        servers.peek().is_some() && servers.all(|s| s == "127.0.0.53" || s == "127.0.0.54")
    }

    fn resolve_through(name: &str) -> Result<()> {
        let [a, b] = DNS;
        let told =
            all(&[format!("resolvectl dns {name} {a} {b}"), format!("resolvectl domain {name} ~."), format!("resolvectl default-route {name} yes")]);
        let old = std::fs::read_to_string(RESOLV).unwrap_or_default();
        if (told.is_ok() && resolved()) || old == our_resolv() {
            return Ok(());
        }
        crate::state::write(&crate::state::dir(), "resolv.conf", old.as_bytes(), 0o644)?;
        std::fs::write(RESOLV, our_resolv()).map_err(|e| format!("{RESOLV}: {e}").into())
    }

    /// What keeps our network's addresses ours, for when we're gone.
    fn release() {
        quietly(&[format!("ip -4 rule del pref {OURS}"), format!("ip -4 route del unreachable {NET} table {TABLE}")]);
    }

    pub fn leave_exit(_: Option<(&str, &Want)>) -> Result<()> {
        // Left behind by a run that stopped with an exit chosen.
        if !std::path::Path::new("/sys/class/net").join(NAME).exists() {
            release();
        }
        for v in versions() {
            quietly(&(FIRST..=PAST).map(|n| format!("ip {v} rule del pref {n}")).collect::<Vec<_>>());
            quietly(&[format!("ip {v} route del default dev {NAME} table {TABLE}"), format!("ip {v} route del unreachable default table {TABLE}")]);
        }
        quietly(&[format!("resolvectl revert {NAME}")]);
        let saved = crate::state::dir().join("resolv.conf");
        if let Ok(old) = std::fs::read(&saved) {
            // Unless someone else has written it since.
            if std::fs::read_to_string(RESOLV).is_ok_and(|now| now == our_resolv()) {
                std::fs::write(RESOLV, old).map_err(|e| format!("{RESOLV}: {e}"))?;
            }
            let _ = std::fs::remove_file(&saved);
        }
        Ok(())
    }

    pub fn exit_holds(name: &str, want: &Want) -> bool {
        let rules = versions().iter().all(|v| {
            let list = output("ip", &[v, "rule"]).unwrap_or_default();
            (FIRST..).take(rules(v).len()).chain([PAST]).all(|n| list.lines().any(|l| l.starts_with(&format!("{n}:"))))
        });
        let route = || output("ip", &["-4", "route", "show", "table", &TABLE.to_string()]).is_ok_and(|r| r.contains(&format!("default dev {name}")));
        // systemd-resolved may have started after us, and know nothing of it.
        let told = || output("resolvectl", &["dns", name]).is_ok_and(|d| d.contains(&DNS[0].to_string()));
        let lookups = || if resolved() { told() } else { std::fs::read_to_string(RESOLV).is_ok_and(|t| t == our_resolv()) };
        rules && (want.address.is_none() || (route() && lookups()))
    }

    pub fn close(name: &str, want: &Want) {
        let _ = offer_exit(name, want);
        let _ = iptables("-D", &chains());
        quietly(&["nft delete table ip riftdoor".into()]);
        // With an exit chosen these stay too, or what is meant for our devices would go to the local network.
        if !want.using {
            release();
            let _ = leave_exit(None);
        }
    }

    pub fn bypass(socket: &socket2::SockRef<'_>, _v6: bool) {
        let _ = socket.set_mark(MARK); // only root may, and only root's process has a tunnel to stay out of
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use std::num::NonZeroU32;
    use std::os::fd::FromRawFd;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    static USING: AtomicBool = AtomicBool::new(false);
    /// The rules last given to pf, and how it lists them.
    static LOADED: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));
    const PF: &str = "com.apple/riftdoor"; // under the anchor the system's own rules already load
    const FORWARD: &str = "net.inet.ip.forwarding";
    const RESOLVERS: &str = "State:/Network/Service/riftdoor/DNS";

    pub fn open() -> io::Result<(OwnedFd, String)> {
        unsafe {
            let fd = libc::socket(libc::PF_SYSTEM, libc::SOCK_DGRAM, libc::SYSPROTO_CONTROL);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut info: libc::ctl_info = std::mem::zeroed();
            for (to, from) in info.ctl_name.iter_mut().zip(b"com.apple.net.utun_control") {
                *to = *from as _;
            }
            if libc::ioctl(fd.as_raw_fd(), libc::CTLIOCGINFO, &mut info) < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut addr: libc::sockaddr_ctl = std::mem::zeroed();
            addr.sc_len = size_of::<libc::sockaddr_ctl>() as u8;
            addr.sc_family = libc::AF_SYSTEM as u8;
            addr.ss_sysaddr = libc::AF_SYS_CONTROL as u16;
            addr.sc_id = info.ctl_id; // unit 0: the next free utun
            if libc::connect(fd.as_raw_fd(), (&raw const addr).cast(), size_of_val(&addr) as u32) < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut name = [0u8; 32];
            let mut len = name.len() as u32;
            if libc::getsockopt(fd.as_raw_fd(), libc::SYSPROTO_CONTROL, libc::UTUN_OPT_IFNAME, name.as_mut_ptr().cast(), &mut len) < 0 {
                return Err(io::Error::last_os_error());
            }
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
            Ok((fd, String::from_utf8_lossy(&name[..len as usize - 1]).into()))
        }
    }

    pub fn set_address(name: &str, ip: Ipv4Addr) -> Result<()> {
        run(&format!("/sbin/ifconfig {name} inet {ip} {ip} netmask 255.255.0.0 mtu {MTU} up"))?;
        quietly(&[format!("/sbin/route -q -n delete -net {NET}")]);
        run(&format!("/sbin/route -q -n add -net {NET} -interface {name}"))
    }

    pub fn protect(name: &str, want: &Want) -> Result<()> {
        offer_exit(name, want)
    }

    /// Also not when the rules should be others by now: the machine went from Wi-Fi to a cable, say.
    pub fn protected(name: &str, want: &Want) -> bool {
        let now = (rules(name, want), listed());
        let forwards = || output("/usr/sbin/sysctl", &["-n", FORWARD]).is_ok_and(|f| f.trim() == "1");
        *LOADED.lock().expect("no one panics with it") == now && firewall_works() && (!want.offering || forwards())
    }

    fn listed() -> String {
        ["nat", "rules"].map(|what| output("/sbin/pfctl", &["-a", PF, "-s", what]).unwrap_or_default()).concat()
    }

    /// Everything we ask of pf, replaced in one step.
    fn rules(name: &str, want: &Want) -> String {
        let mut r = String::new();
        if want.offering
            && let Some((_, out, _)) = default_interface()
        {
            r += &format!("nat on {out} inet from {NET} to any -> ({out})\n");
        }
        if let Some(ip) = want.address {
            // Nobody but our devices may use our addresses, whichever way they come in.
            r += &format!("pass quick on lo0 inet from any to {NET} no state\n");
            r += &format!("block drop in quick on ! {name} inet from any to {NET}\nblock drop in quick on ! {name} inet from {NET} to any\n");
            if want.offering {
                // And nobody may come in through an exit, only answers.
                r += &format!(
                    "pass in quick on {name} inet from {NET} to any keep state\npass out quick on {name} inet from {ip} to any keep state\n"
                );
                r += &format!("block drop out quick on {name}\n");
            }
        }
        if want.using {
            // The routes send everything into the tunnel; this holds when they don't, or when it's gone. Only private
            // addresses stay reachable, because a local network can hand out routes for any address it likes.
            r += "pass out quick on lo0 all no state\n";
            if want.address.is_some() {
                r += &format!("pass out quick on {name} all no state\n");
            }
            r += &format!("block return out quick inet from any to {NET}\n");
            if want.port != 0 {
                r += &format!("pass out quick proto udp from any port {} to any no state\n", want.port);
            }
            for s in &want.servers {
                r += &format!("pass out quick proto tcp from any to {} port {} user root no state\n", s.ip(), s.port());
            }
            r += "block return out quick proto { tcp, udp } from any to any port 53\n";
            r += "pass out quick inet from any to { 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, 224.0.0.0/24, 255.255.255.255 } no state\n";
            r += "pass out quick inet6 from any to { fe80::/10, fc00::/7, ff00::/8 } no state\nblock return out quick all\n";
        }
        r
    }

    fn firewall(name: &str, want: &Want) -> Result<()> {
        let rules = rules(name, want);
        pipe("/sbin/pfctl", &["-a", PF, "-f", "-"], &rules)?;
        quietly(&["/sbin/pfctl -e".into()]); // fails when it's already on
        *LOADED.lock().expect("no one panics with it") = (rules, listed());
        if firewall_works() { Ok(()) } else { Err("another program has replaced the system's firewall rules (pf), ours included".into()) }
    }

    fn firewall_works() -> bool {
        output("/sbin/pfctl", &["-s", "info"]).is_ok_and(|i| i.contains("Status: Enabled"))
            && output("/sbin/pfctl", &["-s", "rules"]).is_ok_and(|r| r.contains("anchor \"com.apple/*\""))
    }

    pub fn offer_exit(name: &str, want: &Want) -> Result<()> {
        firewall(name, want)?;
        let enabled = output("/usr/sbin/sysctl", &["-n", FORWARD])?.trim() == "1";
        forwarding(want.offering, enabled, run("/sbin/ifconfig bridge100").is_ok(), |on| {
            run(&format!("/usr/sbin/sysctl -w {FORWARD}={}", u8::from(on)))
        })
    }

    /// Two routes that together beat the default one without replacing it, and a firewall that lets nothing around them.
    pub fn use_exit(name: &str, want: &Want) -> Result<()> {
        USING.store(true, Ordering::Relaxed);
        firewall(name, want)?;
        if want.address.is_none() {
            return Ok(());
        }
        quietly(&["0.0.0.0/1", "128.0.0.0/1"].map(|net| format!("/sbin/route -q -n add -net {net} -interface {name}"))); // may be there
        if !routed(name) {
            return Err("something else, such as another VPN, has the routes it needs".into());
        }
        let [a, b] = DNS;
        pipe("/usr/sbin/scutil", &[], &format!("d.init\nd.add ServerAddresses * {a} {b}\nd.add SupplementalMatchDomains * \"\"\nset {RESOLVERS}\n"))
    }

    fn routed(name: &str) -> bool {
        let through = |to| output("/sbin/route", &["-n", "get", to]).is_ok_and(|r| r.lines().any(|l| l.trim() == format!("interface: {name}")));
        through("1.1.1.1") && through("203.0.113.1")
    }

    pub fn leave_exit(tun: Option<(&str, &Want)>) -> Result<()> {
        USING.store(false, Ordering::Relaxed);
        let _ = pipe("/usr/sbin/scutil", &[], &format!("remove {RESOLVERS}\n"));
        if let Some((_, real, Some(_))) = default_interface() {
            quietly(&[format!("/sbin/route -q -n delete -ifscope {real} default")]);
        }
        // Without the interface there are no routes to it either.
        let Some((name, want)) = tun else {
            // The rest are a running device's, which will replace the exit's too, but may not be there.
            return if blocks() { run(&format!("/sbin/pfctl -a {PF} -F all")) } else { Ok(()) };
        };
        quietly(&["0.0.0.0/1", "128.0.0.0/1"].map(|net| format!("/sbin/route -q -n delete -net {net} -interface {name}")));
        firewall(name, want)
    }

    fn blocks() -> bool {
        listed().contains("block return out quick all")
    }

    pub fn exit_holds(name: &str, want: &Want) -> bool {
        firewall_works() && blocks() && (want.address.is_none() || routed(name))
    }

    pub fn close(name: &str, want: &Want) {
        // The interface goes with us, and its name to whoever asks next.
        let left = Want { using: want.using, ..Want::default() };
        let _ = offer_exit(name, &left);
        if !want.using {
            let _ = leave_exit(Some((name, &left)));
        }
    }

    pub fn bypass(socket: &socket2::SockRef<'_>, v6: bool) {
        let real = if USING.load(Ordering::Relaxed) { default_interface() } else { None };
        // A socket bound to an interface isn't offered the default route while other routes beat it, only one marked as that
        // interface's own.
        if let Some((_, name, Some(gateway))) = &real {
            // The second is for one that is there with the last network's gateway.
            quietly(&["add", "change"].map(|what| format!("/sbin/route -q -n {what} -ifscope {name} default {gateway}")));
        }
        let index = real.map(|d| d.0);
        // A dual-stack socket needs both; the one that doesn't apply fails harmlessly.
        if v6 {
            let _ = socket.bind_device_by_index_v6(index);
        }
        let _ = socket.bind_device_by_index_v4(index);
    }

    /// The interface and gateway of the real default route, which the two halves above leave in place.
    fn default_interface() -> Option<(NonZeroU32, String, Option<String>)> {
        let text = output("/sbin/route", &["-n", "get", "default"]).ok()?;
        let field = |name| text.lines().find_map(|l| l.trim().strip_prefix(name)).map(str::to_string);
        let name = field("interface: ")?;
        let c = std::ffi::CString::new(name.clone()).ok()?;
        Some((NonZeroU32::new(unsafe { libc::if_nametoindex(c.as_ptr()) })?, name, field("gateway: ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_file_keeps_what_isnt_ours() {
        let names = [(ip(1), "nas".to_string()), (ip(258), "phone".to_string())];
        let one = with_names(b"127.0.0.1 localhost\n", &names);
        assert_eq!(one, format!("127.0.0.1 localhost\n{BEGIN}\n10.213.0.1 nas.rift\n10.213.1.2 phone.rift\n{END}\n").as_bytes());
        assert_eq!(with_names(&one, &names), one);
        assert_eq!(with_names(&one, &[]), b"127.0.0.1 localhost\n");
        assert_eq!(with_names(&[&one, &b"::1 after\n"[..]].concat(), &[]), b"127.0.0.1 localhost\n::1 after\n");
        // As Windows has it, with a word in an old encoding and no end to the last line.
        let two = with_names(b"# f\xfcr\r\n::1 x", &names[..1]);
        assert_eq!(two, [b"# f\xfcr\r\n::1 x\r\n", format!("{BEGIN}\r\n10.213.0.1 nas.rift\r\n{END}\r\n").as_bytes()].concat());
        assert_eq!(with_names(&two, &[]), b"# f\xfcr\r\n::1 x\r\n");
    }

    #[test]
    fn slots() {
        assert_eq!(slot(ip(513)), Some(513));
        assert_eq!(slot(Ipv4Addr::new(10, 214, 0, 1)), None);
    }
}
