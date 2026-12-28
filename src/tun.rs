//! The network interface, and everything done to the machine around it: address, routes, names and DNS. All of it is
//! undone when the `Tun` is dropped. On a phone the system does it, and only gets told what.
#![cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]

use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Command, Stdio};

use serde::Serialize;
use tokio::io::unix::AsyncFd;

use crate::Result;

/// Everyone's devices live in 10.213.0.0/16. Not 100.64.0.0/10, so Riftdoor and Tailscale can run side by side.
pub const NET: [u8; 2] = [10, 213];
pub const MTU: usize = 1280;
/// The resolvers used through an exit, so lookups don't stay on the local network.
pub const DNS: [Ipv4Addr; 2] = [Ipv4Addr::new(9, 9, 9, 9), Ipv4Addr::new(1, 1, 1, 1)];

pub fn ip(slot: u16) -> Ipv4Addr {
    let [a, b] = slot.to_be_bytes();
    Ipv4Addr::new(NET[0], NET[1], a, b)
}

/// The slot behind one of our addresses.
pub fn slot(ip: Ipv4Addr) -> Option<u16> {
    let [a, b, c, d] = ip.octets();
    ([a, b] == NET).then(|| u16::from_be_bytes([c, d]))
}

/// What a phone's system is to set up. The include/riftdoor.h that apps are written against explains each.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Settings {
    pub addresses: Vec<String>,
    pub routes: Vec<String>,
    pub dns: Vec<Ipv4Addr>,
    pub match_domains: Vec<String>,
    pub mtu: usize,
}

impl Settings {
    fn new(ip: Ipv4Addr, exit: bool) -> Settings {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (ip, net) = (format!("{ip}/32"), format!("{}.{}.0.0/16", NET[0], NET[1]));
        // With an exit, IPv6 comes into the tunnel too, where it ends, so it can't leak. It needs an address for that.
        let (addresses, routes) = if exit { (list(&[&ip, "fd72:6966:7464::1/128"]), list(&["0.0.0.0/0", "::/0"])) } else { (vec![ip], vec![net]) };
        let match_domains = list(&[if exit { "" } else { "rift" }]);
        Settings { addresses, routes, dns: crate::dns::SLOTS.map(self::ip).into(), match_domains, mtu: MTU }
    }
}

/// Has a phone's system set its tunnel up anew, and gives the interface to use from now on.
pub type Configure = Box<dyn FnMut(&Settings) -> Result<OwnedFd> + Send + Sync>;

pub struct Tun {
    /// None until a phone's system has made the interface, which takes an address.
    fd: Option<AsyncFd<OwnedFd>>,
    /// None when something else set the interface up: a phone's system, or a test.
    name: Option<String>,
    phone: Option<Configure>,
    /// Apple's systems put a 4-byte address family in front of every packet.
    header: bool,
    address: Option<Ipv4Addr>,
    offering: bool,
    using: bool,
}

impl Tun {
    pub fn create() -> Result<Tun> {
        let (fd, name) = sys::open().map_err(|e| match e.raw_os_error() {
            Some(libc::EPERM | libc::EACCES) => "making a network interface needs root: run this with sudo".to_string(),
            _ => format!("can't make a network interface: {e}"),
        })?;
        // Leftovers of a run that was killed.
        sys::use_exit(&name, false);
        sys::offer_exit(&name, false).ok();
        Self::from_fd(fd, Some(name))
    }

    pub fn from_fd(fd: OwnedFd, name: Option<String>) -> Result<Tun> {
        let mut t = Tun { fd: None, name, phone: None, header: false, address: None, offering: false, using: false };
        t.take(fd)?;
        Ok(t)
    }

    pub fn phone(configure: Configure) -> Tun {
        Tun { fd: None, name: None, phone: Some(configure), header: false, address: None, offering: false, using: false }
    }

    fn take(&mut self, fd: OwnedFd) -> Result<()> {
        #[cfg(target_vendor = "apple")]
        {
            // Its interfaces are sockets connected to the system itself, unlike the ones in tests.
            self.header = socket2::SockRef::from(&fd).peer_addr().is_ok_and(|a| i32::from(a.family()) == libc::AF_SYSTEM);
        }
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        // SAFETY: the AsyncFd owns the descriptor, which stays the same and open for as long as it lives.
        self.fd = Some(unsafe { AsyncFd::register(fd)? });
        Ok(())
    }

    pub fn is_phone(&self) -> bool {
        self.phone.is_some()
    }

    pub async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(fd) = &self.fd else { return std::future::pending().await };
        loop {
            let mut ready = fd.readable().await?;
            if let Ok(r) = ready.try_io(|fd| read(fd.as_raw_fd(), buf, self.header)) {
                return r;
            }
        }
    }

    pub fn try_recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.fd.as_ref().map_or(Err(io::ErrorKind::WouldBlock.into()), |fd| read(fd.as_raw_fd(), buf, self.header))
    }

    /// Hands an IPv4 packet to the system. A full queue drops it, as a network would.
    pub fn send(&self, packet: &[u8]) {
        let Some(fd) = &self.fd else { return };
        let family = (libc::AF_INET as u32).to_be_bytes();
        let parts = [
            libc::iovec { iov_base: family.as_ptr() as *mut _, iov_len: 4 },
            libc::iovec { iov_base: packet.as_ptr() as *mut _, iov_len: packet.len() },
        ];
        let parts = if self.header { &parts[..] } else { &parts[1..] };
        unsafe { libc::writev(fd.as_raw_fd(), parts.as_ptr(), parts.len() as i32) };
    }

    pub fn set_address(&mut self, ip: Ipv4Addr) -> Result<()> {
        // Setting the same one again would take the routes through the interface down with the old one.
        if self.address == Some(ip) {
            return Ok(());
        }
        self.name.as_ref().map_or(Ok(()), |n| sys::set_address(n, ip))?;
        self.configure(ip, self.using)?;
        self.address = Some(ip);
        if self.using && self.name.is_some() {
            self.use_exit(false)?;
            self.use_exit(true)?;
        }
        Ok(())
    }

    fn configure(&mut self, ip: Ipv4Addr, exit: bool) -> Result<()> {
        if let Some(configure) = &mut self.phone {
            let fd = configure(&Settings::new(ip, exit))?;
            self.take(fd)?;
        }
        Ok(())
    }

    /// Lets the network's other devices reach the internet through this one.
    pub fn offer_exit(&mut self, on: bool) -> Result<()> {
        let Some(n) = self.name.as_ref().filter(|_| self.offering != on) else { return Ok(()) };
        self.offering = on;
        sys::offer_exit(n, on)
    }

    /// Sends this device's internet traffic into the interface. What the local network is asked for directly stays there.
    pub fn use_exit(&mut self, on: bool) -> Result<()> {
        if self.using == on {
            return Ok(());
        }
        if let Some(ip) = self.address {
            self.configure(ip, on)?;
        }
        self.using = on;
        if let Some(n) = &self.name {
            sys::use_exit(n, on);
        }
        Ok(())
    }

    pub fn using_exit(&self) -> bool {
        self.using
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
        self.phone = None; // its system takes the tunnel down itself
        let _ = self.use_exit(false);
        let _ = self.offer_exit(false);
        self.set_names(&[]);
    }
}

fn read(fd: i32, buf: &mut [u8], header: bool) -> io::Result<usize> {
    let mut family = [0u8; 4];
    let parts = [
        libc::iovec { iov_base: family.as_mut_ptr() as *mut _, iov_len: 4 },
        libc::iovec { iov_base: buf.as_mut_ptr() as *mut _, iov_len: buf.len() },
    ];
    let (parts, skip) = if header { (&parts[..], 4) } else { (&parts[1..], 0) };
    let n = unsafe { libc::readv(fd, parts.as_ptr(), parts.len() as i32) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok((n as usize).saturating_sub(skip)) }
}

const BEGIN: &str = "# riftdoor begin";
const END: &str = "# riftdoor end";

fn write_names(names: &[(Ipv4Addr, String)]) {
    let path = "/etc/hosts";
    let Ok(old) = std::fs::read_to_string(path) else { return };
    let new = with_names(&old, names);
    // In place: the file may be a mount of its own (containers), which can't be replaced.
    if new != old
        && let Err(e) = std::fs::write(path, new)
    {
        eprintln!("{path}: {e}");
    }
}

fn with_names(hosts: &str, names: &[(Ipv4Addr, String)]) -> String {
    let (mut out, mut ours) = (String::new(), false);
    for line in hosts.lines() {
        ours |= line == BEGIN;
        if !ours {
            out += &format!("{line}\n");
        }
        ours &= line != END;
    }
    if !names.is_empty() {
        let lines: String = names.iter().map(|(ip, n)| format!("{ip} {n}.rift\n")).collect();
        out += &format!("{BEGIN}\n{lines}{END}\n");
    }
    out
}

/// Keeps one of our own sockets out of the tunnel. Call it again whenever an exit is turned on or off, or the machine
/// changes networks.
pub fn bypass(socket: &socket2::SockRef<'_>, v6: bool) {
    sys::bypass(socket, v6);
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!("{program} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()).into())
}

/// Runs each command, saying what failed and going on.
fn each(commands: &[&str]) {
    for c in commands {
        let words: Vec<_> = c.split(' ').collect();
        if let Err(e) = run(words[0], &words[1..]) {
            eprintln!("{e}");
        }
    }
}

/// For taking down what may not be there.
fn quietly(commands: &[&str]) {
    for c in commands {
        let words: Vec<_> = c.split(' ').collect();
        let _ = run(words[0], &words[1..]);
    }
}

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

    pub fn offer_exit(_: &str, _: bool) -> Result<()> {
        Ok(())
    }

    pub fn use_exit(_: &str, _: bool) {}

    pub fn bypass(_: &socket2::SockRef<'_>, _: bool) {}
}

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::os::fd::FromRawFd;

    const MARK: u32 = 0x7269;
    const RESOLV: &str = "/etc/resolv.conf";

    pub fn open() -> io::Result<(OwnedFd, String)> {
        let name = "rift0";
        unsafe {
            let fd = libc::open(c"/dev/net/tun".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut req: libc::ifreq = std::mem::zeroed();
            for (to, from) in req.ifr_name.iter_mut().zip(name.bytes()) {
                *to = from as _;
            }
            req.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as i16;
            if libc::ioctl(fd.as_raw_fd(), libc::TUNSETIFF as _, &req) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((fd, name.into()))
        }
    }

    pub fn set_address(name: &str, ip: Ipv4Addr) -> Result<()> {
        run("ip", &["addr", "flush", "dev", name])?;
        run("ip", &["addr", "add", &format!("{ip}/16"), "dev", name])?;
        run("ip", &["link", "set", name, "mtu", &MTU.to_string(), "up"])
    }

    /// Turns a kernel setting on, unless it is already: in a container it can only be read.
    fn set_sysctl(name: &str) -> io::Result<()> {
        let path = std::path::Path::new("/proc/sys").join(name);
        if std::fs::read_to_string(&path)?.trim() == "1" { Ok(()) } else { std::fs::write(path, "1") }
    }

    pub fn offer_exit(name: &str, on: bool) -> Result<()> {
        let net = format!("{}.{}.0.0/16", NET[0], NET[1]);
        let rules = [
            format!("POSTROUTING -t nat -s {net} ! -o {name} -j MASQUERADE"),
            format!("FORWARD -i {name} -s {net} -j ACCEPT"),
            format!("FORWARD -o {name} -d {net} -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"),
        ];
        let iptables = run("iptables", &["-w", "-S", "FORWARD"]).is_ok();
        if iptables {
            for r in &rules {
                quietly(&[&format!("iptables -w -D {r}")]);
            }
        } else {
            quietly(&["nft delete table ip riftdoor"]);
        }
        if !on {
            return Ok(());
        }
        set_sysctl("net/ipv4/ip_forward").map_err(|e| format!("can't turn on IP forwarding: {e}"))?;
        if iptables {
            for r in &rules {
                run("iptables", &["-w", "-I"].into_iter().chain(r.split(' ')).collect::<Vec<_>>())?;
            }
            return Ok(());
        }
        let table = format!(
            "table ip riftdoor {{ chain post {{ type nat hook postrouting priority 100; ip saddr {net} oifname != \"{name}\" masquerade; }} }}"
        );
        pipe("nft", &["-f", "-"], &table).map_err(|e| format!("being an exit needs iptables or nft: {e}").into())
    }

    /// wg-quick's way: everything but our own marked sockets goes by a table whose default is the tunnel, except what
    /// the main table has a more specific route for, such as the local network. IPv6 is refused, so it can't leak.
    pub fn use_exit(name: &str, on: bool) {
        for v in ["-4", "-6"] {
            quietly(&[&format!("ip {v} rule del pref 5100"), &format!("ip {v} rule del pref 5101"), &format!("ip {v} route flush table {MARK}")]);
        }
        quietly(&[&format!("resolvectl revert {name}")]);
        let saved = crate::state::dir().join("resolv.conf");
        if std::fs::read(&saved).is_ok_and(|old| std::fs::write(RESOLV, old).is_ok()) {
            let _ = std::fs::remove_file(&saved);
        }
        if !on {
            return;
        }
        let _ = set_sysctl("net/ipv4/conf/all/src_valid_mark"); // or a strict rp_filter drops what the server answers
        each(&[
            &format!("ip -4 route add default dev {name} table {MARK}"),
            // Should that route ever go, traffic stops here instead of falling through to the open one.
            &format!("ip -4 route add unreachable default metric 9999 table {MARK}"),
            "ip -4 rule add pref 5100 table main suppress_prefixlength 0",
            &format!("ip -4 rule add pref 5101 not fwmark {MARK} table {MARK}"),
        ]);
        if std::path::Path::new("/proc/net/if_inet6").exists() {
            each(&[
                &format!("ip -6 route add unreachable default table {MARK}"),
                "ip -6 rule add pref 5100 table main suppress_prefixlength 0",
                &format!("ip -6 rule add pref 5101 not fwmark {MARK} table {MARK}"),
            ]);
        }
        if run("resolvectl", &["dns", name, &DNS[0].to_string(), &DNS[1].to_string()]).is_ok() {
            each(&[&format!("resolvectl domain {name} ~."), &format!("resolvectl default-route {name} yes")]);
        } else if let Ok(old) = std::fs::read(RESOLV) {
            let new: String = DNS.iter().map(|d| format!("nameserver {d}\n")).collect();
            if let Err(e) = std::fs::write(&saved, old).and_then(|()| std::fs::write(RESOLV, new)) {
                eprintln!("{RESOLV}: {e}");
            }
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
    use std::sync::atomic::{AtomicBool, Ordering};

    static USING: AtomicBool = AtomicBool::new(false);
    const PF: &str = "com.apple/riftdoor"; // under the anchor the system's own rules already load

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
        let ip = ip.to_string();
        run("/sbin/ifconfig", &[name, "inet", &ip, &ip, "netmask", "255.255.0.0", "mtu", &MTU.to_string(), "up"])?;
        let net = format!("{}.{}.0.0/16", NET[0], NET[1]);
        quietly(&[&format!("/sbin/route -q -n delete -net {net}")]);
        run("/sbin/route", &["-q", "-n", "add", "-net", &net, "-interface", name])
    }

    pub fn offer_exit(name: &str, on: bool) -> Result<()> {
        if !on {
            quietly(&[&format!("/sbin/pfctl -a {PF} -F all")]);
            return Ok(());
        }
        run("/usr/sbin/sysctl", &["-w", "net.inet.ip.forwarding=1"])?;
        let out = default_interface().ok_or("there's no internet connection to share")?.1;
        let net = format!("{}.{}.0.0/16", NET[0], NET[1]);
        pipe(
            "/sbin/pfctl",
            &["-a", PF, "-f", "-"],
            &format!("nat on {out} inet from {net} to any -> ({out})\npass quick on {name} inet from {net} to any\n"),
        )?;
        quietly(&["/sbin/pfctl -e"]); // fails when it's already on
        Ok(())
    }

    /// Two routes that together beat the default one without replacing it; local networks are still more specific.
    /// IPv6 is sent nowhere, so it can't leak.
    pub fn use_exit(name: &str, on: bool) {
        USING.store(on, Ordering::Relaxed);
        let dns = "State:/Network/Service/riftdoor/DNS";
        if on {
            each(&[
                &format!("/sbin/route -q -n add -net 0.0.0.0/1 -interface {name}"),
                &format!("/sbin/route -q -n add -net 128.0.0.0/1 -interface {name}"),
                "/sbin/route -q -n add -inet6 -net ::/1 ::1 -reject",
                "/sbin/route -q -n add -inet6 -net 8000::/1 ::1 -reject",
            ]);
            let set = format!(
                "d.init\nd.add ServerAddresses * {}\nd.add SupplementalMatchDomains * \"\"\nset {dns}\n",
                DNS.map(|d| d.to_string()).join(" ")
            );
            if let Err(e) = pipe("/usr/sbin/scutil", &[], &set) {
                eprintln!("{e}");
            }
        } else {
            for r in ["-net 0.0.0.0/1", "-net 128.0.0.0/1"] {
                quietly(&[&format!("/sbin/route -q -n delete {r} -interface {name}")]);
            }
            quietly(&["/sbin/route -q -n delete -inet6 -net ::/1 ::1", "/sbin/route -q -n delete -inet6 -net 8000::/1 ::1"]);
            let _ = pipe("/usr/sbin/scutil", &[], &format!("remove {dns}\n"));
        }
    }

    pub fn bypass(socket: &socket2::SockRef<'_>, v6: bool) {
        let index = if USING.load(Ordering::Relaxed) { default_interface().map(|d| d.0) } else { None };
        // A dual-stack socket needs both; the one that doesn't apply fails harmlessly.
        if v6 {
            let _ = socket.bind_device_by_index_v6(index);
        }
        let _ = socket.bind_device_by_index_v4(index);
    }

    /// The interface of the real default route, which the two halves above leave in place.
    fn default_interface() -> Option<(NonZeroU32, String)> {
        let out = Command::new("/sbin/route").args(["-n", "get", "default"]).stdin(Stdio::null()).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let name = text.lines().find_map(|l| l.trim().strip_prefix("interface: "))?.to_string();
        let c = std::ffi::CString::new(name.clone()).ok()?;
        Some((NonZeroU32::new(unsafe { libc::if_nametoindex(c.as_ptr()) })?, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_file_keeps_what_isnt_ours() {
        let names = [(ip(1), "nas".to_string()), (ip(258), "phone".to_string())];
        let one = with_names("127.0.0.1 localhost\n", &names);
        assert_eq!(one, format!("127.0.0.1 localhost\n{BEGIN}\n10.213.0.1 nas.rift\n10.213.1.2 phone.rift\n{END}\n"));
        assert_eq!(with_names(&one, &names), one);
        assert_eq!(with_names(&one, &[]), "127.0.0.1 localhost\n");
        assert_eq!(with_names(&format!("{one}::1 after\n"), &[]), "127.0.0.1 localhost\n::1 after\n");
    }

    #[test]
    fn slots() {
        assert_eq!(slot(ip(513)), Some(513));
        assert_eq!(slot(Ipv4Addr::new(10, 214, 0, 1)), None);
    }
}
