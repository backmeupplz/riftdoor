//! What Windows does its own way: the interface (Wintun, whose signed DLL we carry), the firewall that keeps an exit from
//! leaking, the background service, and files only administrators read.

use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io;
use std::net::Ipv4Addr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawSocket, FromRawHandle, IntoRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use tokio::net::UdpSocket;
use tokio::sync::Notify;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::*;
use windows_sys::Win32::Networking::WinSock::*;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE};
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
use windows_sys::Win32::System::ErrorReporting::{WerAddExcludedApplication, WerRemoveExcludedApplication};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_DEFAULT;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx, WT_EXECUTEINWAITTHREAD};
use windows_sys::core::{GUID, PCWSTR, PWSTR, w};

use crate::tun::{DNS, MTU, Tun, Want, output};
use crate::{Result, node, state};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// For the calls that return an error code.
fn check(what: &str, code: u32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(format!("{what}: {}", io::Error::from_raw_os_error(code as i32)).into()) }
}

/// Windows' own folder, asked for rather than taken from the environment, which others may set.
pub fn system32() -> PathBuf {
    let mut buf = [0; 260];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    std::ffi::OsString::from_wide(&buf[..n as usize]).into()
}

fn tool(name: &str) -> String {
    system32().join(name).to_string_lossy().into()
}

/// Makes a file that only administrators and the system can open, whatever its folder allows. It is theirs too, or a
/// user could give themselves access again as its owner.
pub fn create_private(path: &Path) -> io::Result<File> {
    let who = Descriptor::new(w!("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)"))?;
    let security = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: who.0, bInheritHandle: 0 };
    unsafe {
        let file = CreateFileW(wide(path).as_ptr(), FILE_GENERIC_WRITE, 0, &security, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, null_mut());
        if file == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(File::from_raw_handle(file)) }
    }
}

/// Who may do what to something, from Windows' notation for it, and its size.
struct Descriptor(*mut c_void, u32);

impl Descriptor {
    fn new(text: PCWSTR) -> io::Result<Descriptor> {
        let mut d = Descriptor(null_mut(), 0);
        let made = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text, SDDL_REVISION_1, &mut d.0, &mut d.1) };
        if made == 0 { Err(io::Error::last_os_error()) } else { Ok(d) }
    }

    /// As the packet filter takes it. Good for as long as `self` is.
    fn blob(&self) -> FWP_BYTE_BLOB {
        FWP_BYTE_BLOB { size: self.1, data: self.0.cast() }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

// ---- The interface ----

#[cfg(target_arch = "x86_64")]
const DLL: &[u8] = include_bytes!("../wintun/amd64.dll");
#[cfg(target_arch = "aarch64")]
const DLL: &[u8] = include_bytes!("../wintun/arm64.dll");
/// Always the same, so Windows takes it for the same network every time.
const ADAPTER: GUID = GUID::from_u128(0x5b0d7c2e_9a41_4f63_8c1d_72696674646f);

type Handle = *mut c_void;

/// The functions of wintun.h that we use.
struct Api {
    create: unsafe extern "system" fn(*const u16, *const u16, *const GUID) -> Handle,
    close: unsafe extern "system" fn(Handle),
    luid: unsafe extern "system" fn(Handle, *mut u64),
    start: unsafe extern "system" fn(Handle, u32) -> Handle,
    end: unsafe extern "system" fn(Handle),
    event: unsafe extern "system" fn(Handle) -> HANDLE,
    receive: unsafe extern "system" fn(Handle, *mut u32) -> *const u8,
    release: unsafe extern "system" fn(Handle, *const u8),
    allocate: unsafe extern "system" fn(Handle, u32) -> *mut u8,
    send: unsafe extern "system" fn(Handle, *const u8),
}

/// F is the function's type.
unsafe fn get<F>(dll: HMODULE, name: &std::ffi::CStr) -> io::Result<F> {
    let f = unsafe { GetProcAddress(dll, name.as_ptr().cast()) }.ok_or_else(io::Error::last_os_error)?;
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    Ok(unsafe { std::mem::transmute_copy(&f) })
}

impl Api {
    fn load() -> io::Result<Api> {
        // Windows loads DLLs from files only. This one is ours alone to write, like the key beside it.
        let (dir, name) = (state::dir(), "wintun.dll");
        let path = dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(DLL) {
            state::write(&dir, name, DLL, 0o600).map_err(|e| io::Error::other(e.to_string()))?;
        }
        unsafe {
            let dll = LoadLibraryExW(wide(&path).as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if dll.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Api {
                create: get(dll, c"WintunCreateAdapter")?,
                close: get(dll, c"WintunCloseAdapter")?,
                luid: get(dll, c"WintunGetAdapterLUID")?,
                start: get(dll, c"WintunStartSession")?,
                end: get(dll, c"WintunEndSession")?,
                event: get(dll, c"WintunGetReadWaitEvent")?,
                receive: get(dll, c"WintunReceivePacket")?,
                release: get(dll, c"WintunReleaseReceivePacket")?,
                allocate: get(dll, c"WintunAllocateSendPacket")?,
                send: get(dll, c"WintunSendPacket")?,
            })
        }
    }
}

pub struct Wintun {
    api: Api,
    adapter: Handle,
    session: Handle,
    /// Told by a thread of the system's whenever packets arrive.
    ready: Arc<Notify>,
    wait: HANDLE,
}

// SAFETY: Wintun's sessions can be used from any thread, and from several at once.
unsafe impl Send for Wintun {}
unsafe impl Sync for Wintun {}

unsafe extern "system" fn arrived(ready: *mut c_void, _: bool) {
    unsafe { &*ready.cast::<Notify>() }.notify_one();
}

impl Wintun {
    fn receive(&self, buf: &mut [u8]) -> io::Result<usize> {
        unsafe {
            let mut len = 0;
            let packet = (self.api.receive)(self.session, &mut len);
            if packet.is_null() {
                let e = io::Error::last_os_error();
                return Err(if e.raw_os_error() == Some(ERROR_NO_MORE_ITEMS as i32) { io::ErrorKind::WouldBlock.into() } else { e });
            }
            let len = buf.len().min(len as usize);
            buf[..len].copy_from_slice(std::slice::from_raw_parts(packet, len));
            (self.api.release)(self.session, packet);
            Ok(len)
        }
    }

    fn send(&self, packet: &[u8]) {
        unsafe {
            let to = (self.api.allocate)(self.session, packet.len() as u32);
            if !to.is_null() {
                to.copy_from_nonoverlapping(packet.as_ptr(), packet.len());
                (self.api.send)(self.session, to);
            }
        }
    }
}

impl Drop for Wintun {
    /// The system forgets the interface with its address and routes, even if we die without getting here.
    fn drop(&mut self) {
        unsafe {
            if !self.wait.is_null() {
                UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE); // until `arrived` can't run anymore
            }
            if !self.session.is_null() {
                (self.api.end)(self.session);
            }
            (self.api.close)(self.adapter);
        }
    }
}

pub enum Nic {
    Wintun(Wintun),
    /// A test's.
    Socket(UdpSocket),
}

impl Nic {
    pub async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Nic::Socket(s) => s.recv(buf).await,
            Nic::Wintun(w) => loop {
                match w.receive(buf) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => w.ready.notified().await,
                    r => return r,
                }
            },
        }
    }

    pub fn try_recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Nic::Socket(s) => s.try_recv(buf),
            Nic::Wintun(w) => w.receive(buf),
        }
    }

    pub fn send(&self, packet: &[u8]) {
        match self {
            Nic::Socket(s) => drop(s.try_send(packet)),
            Nic::Wintun(w) => w.send(packet),
        }
    }
}

/// The interface's "name" is its index, which both `netsh` and the calls below take.
pub fn open() -> io::Result<(Nic, String)> {
    let api = Api::load()?;
    unsafe {
        let adapter = (api.create)(w!("Riftdoor"), w!("Riftdoor"), &ADAPTER);
        if adapter.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut w = Wintun { api, adapter, session: null_mut(), ready: Arc::default(), wait: null_mut() };
        w.session = (w.api.start)(adapter, 0x40_0000);
        if w.session.is_null()
            || RegisterWaitForSingleObject(
                &mut w.wait,
                (w.api.event)(w.session),
                Some(arrived),
                Arc::as_ptr(&w.ready).cast(),
                INFINITE,
                WT_EXECUTEINWAITTHREAD,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let (mut luid, mut index) = (0, 0);
        (w.api.luid)(adapter, &mut luid);
        match ConvertInterfaceLuidToIndex((&raw const luid).cast(), &mut index) {
            0 => Ok((Nic::Wintun(w), index.to_string())),
            e => Err(io::Error::from_raw_os_error(e as i32)),
        }
    }
}

// ---- Addresses and routes ----

fn index(name: &str) -> u32 {
    name.parse().expect("open() made it from a number")
}

fn v4(ip: Ipv4Addr) -> SOCKADDR_INET {
    let mut a = SOCKADDR_INET::default();
    a.Ipv4.sin_family = AF_INET;
    a.Ipv4.sin_addr.S_un.S_addr = u32::from(ip).to_be();
    a
}

fn interface(index: u32, family: ADDRESS_FAMILY) -> Option<MIB_IPINTERFACE_ROW> {
    let mut row = MIB_IPINTERFACE_ROW { Family: family, InterfaceIndex: index, ..Default::default() };
    (unsafe { GetIpInterfaceEntry(&mut row) } == 0).then_some(row)
}

/// Sets the MTU, and with an exit in use a metric that has Windows ask this interface's resolvers first.
fn tune(index: u32, first: bool) -> Result<()> {
    let mut row = interface(index, AF_INET).ok_or("the network interface is gone")?;
    row.SitePrefixLength = 0; // what it reads as can't be written back
    row.NlMtu = MTU as u32;
    row.UseAutomaticMetric = !first;
    row.Metric = 0;
    check("setting up the network interface", unsafe { SetIpInterfaceEntry(&mut row) })
}

pub(crate) fn set_address(name: &str, ip: Ipv4Addr) -> Result<()> {
    let index = index(name);
    tune(index, false)?;
    unsafe {
        let mut table = null_mut();
        check("reading addresses", GetUnicastIpAddressTable(AF_INET, &mut table))?;
        for row in std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) {
            if row.InterfaceIndex == index {
                DeleteUnicastIpAddressEntry(row);
            }
        }
        FreeMibTable(table.cast());
        let mut row = MIB_UNICASTIPADDRESS_ROW::default();
        InitializeUnicastIpAddressEntry(&mut row);
        (row.InterfaceIndex, row.Address, row.OnLinkPrefixLength) = (index, v4(ip), 16);
        row.DadState = IpDadStatePreferred; // usable at once: nobody else can have it
        check("setting the address", CreateUnicastIpAddressEntry(&row))?;
    }
    let _ = set_dns(name, false); // a run that was killed may have left it, and Windows remembers
    Ok(())
}

/// The interface with the best default route, which the two halves of `use_exit` leave in place.
fn default_interface(family: ADDRESS_FAMILY) -> Option<u32> {
    unsafe {
        let mut table = null_mut();
        if GetIpForwardTable2(family, &mut table) != 0 {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let best = rows.iter().filter(|r| r.DestinationPrefix.PrefixLength == 0).filter_map(|r| {
            let i = interface(r.InterfaceIndex, family).filter(|i| i.Connected)?;
            Some((r.Metric + i.Metric, r.InterfaceIndex))
        });
        let best = best.min().map(|b| b.1);
        FreeMibTable(table.cast());
        best
    }
}

static USING: AtomicBool = AtomicBool::new(false);

pub fn bypass(socket: &socket2::SockRef<'_>, v6: bool) {
    let index = |family| if USING.load(Ordering::Relaxed) { default_interface(family).unwrap_or(0) } else { 0 };
    let set = |level: i32, option, value: u32| unsafe { setsockopt(socket.as_raw_socket() as SOCKET, level, option, (&raw const value).cast(), 4) };
    // A dual-stack socket needs both.
    if v6 {
        set(IPPROTO_IPV6, IPV6_UNICAST_IF, index(AF_INET6));
    }
    set(IPPROTO_IP, IP_UNICAST_IF, index(AF_INET).to_be());
}

// ponytail: being an exit needs a NAT, which not every Windows has. A small one of our own if anyone asks for it.
pub(crate) fn offer_exit(_: &str, want: &Want) -> Result<()> {
    if want.offering { Err("Riftdoor can't be an exit on Windows yet".into()) } else { Ok(()) }
}

/// The two halves of the internet, which together beat the default route without replacing it.
fn halves(index: u32) -> [MIB_IPFORWARD_ROW2; 2] {
    [Ipv4Addr::new(0, 0, 0, 0), Ipv4Addr::new(128, 0, 0, 0)].map(|half| {
        let mut row = MIB_IPFORWARD_ROW2::default();
        unsafe { InitializeIpForwardEntry(&mut row) };
        row.InterfaceIndex = index;
        row.DestinationPrefix = IP_ADDRESS_PREFIX { Prefix: v4(half), PrefixLength: 1 };
        row.NextHop = v4(Ipv4Addr::UNSPECIFIED);
        row.Metric = 0;
        row
    })
}

fn routed(index: u32) -> bool {
    [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(203, 0, 113, 1)].iter().all(|ip| {
        let (mut route, mut source) = (MIB_IPFORWARD_ROW2::default(), SOCKADDR_INET::default());
        let found = unsafe { GetBestRoute2(null(), 0, null(), &v4(*ip), 0, &mut route, &mut source) };
        found == 0 && route.InterfaceIndex == index
    })
}

fn set_dns(name: &str, on: bool) -> Result<()> {
    let netsh = |args: &[&str]| output(&tool("netsh.exe"), &[&["interface", "ipv4"], args].concat()).map(drop);
    if !on {
        return netsh(&["set", "dnsservers", name, "static", "none"]);
    }
    netsh(&["set", "dnsservers", name, "static", &DNS[0].to_string(), "none", "no"])?;
    netsh(&["add", "dnsservers", name, &DNS[1].to_string(), "2", "no"])
}

/// Nobody but our devices may use our addresses, whichever way they come in, and nothing for them leaves another way, where a
/// local network could claim some with a narrower route. That nobody else reaches this device's own is Windows' doing: it
/// takes a packet for an address only from the interface that has it.
pub(crate) fn protect(name: &str, want: &Want) -> Result<()> {
    let index = index(name);
    let (mut luid, mut net) = (luid(index)?, net4(crate::tun::ip(0), 16));
    OURS.lock().expect("nothing panics with it").take(); // its filters have the same keys
    let engine = Engine::open(FWPM_SESSION_FLAG_DYNAMIC)?;
    engine.at_once(|| {
        engine.layer(GUARD)?;
        let elsewhere = &mut [to_net4(&mut net), on_tunnel(FWP_MATCH_NOT_EQUAL, &mut luid), loopback(FWP_MATCH_FLAGS_NONE_SET)];
        engine.add(GUARD, &mut 0, &V4, 15, FWP_ACTION_BLOCK, elsewhere)
    })?;
    *OURS.lock().expect("nothing panics with it") = Some(engine);
    if want.using { allow_tunnel(index) } else { Ok(()) }
}

pub(crate) fn protected(_: &str, _: &Want) -> bool {
    OURS.lock().expect("nothing panics with it").as_ref().is_some_and(|e| e.has(GUARD).unwrap_or(false))
}

fn allow_tunnel(index: u32) -> Result<()> {
    let (mut luid, mut ours) = (luid(index)?, OURS.lock().expect("nothing panics with it"));
    if ours.is_none() {
        *ours = Some(Engine::open(FWPM_SESSION_FLAG_DYNAMIC)?);
    }
    let engine = ours.as_ref().expect("just opened");
    engine.at_once(|| {
        engine.remove(TUNNEL);
        engine.add(TUNNEL, &mut 0, &[V4, V6].concat(), 13, FWP_ACTION_PERMIT, &mut [on_tunnel(FWP_MATCH_EQUAL, &mut luid)])
    })
}

/// Refuses everything in or out, except our own packets, what stays on this machine, private addresses, and getting an
/// address on the local network. Lookups are refused even there. Only private addresses, because a local network can hand
/// out routes for any address it likes. Windows needs this for more than that: programs can pick another interface, and
/// Windows itself asks every interface's resolver.
fn block_all(engine: &Engine) -> Result<()> {
    let both = [V4, V6].concat();
    let mut n = 0;
    engine.layer(EXIT)?;
    engine.add(BOOT, &mut 0, &both, 14, FWP_ACTION_PERMIT, &mut [loopback(FWP_MATCH_FLAGS_ALL_SET)])?;
    engine.add(BOOT, &mut 4, &both, 0, FWP_ACTION_BLOCK, &mut [])?;
    let mut add = |places: &[GUID], weight, action, when: &mut [_]| engine.add(EXIT, &mut n, places, weight, action, when);

    let mut app = null_mut();
    check("reading our own path", unsafe { FwpmGetAppIdFromFileName0(wide(std::env::current_exe()?).as_ptr(), &mut app) })?;
    let ours = when(FWPM_CONDITION_ALE_APP_ID, FWP_MATCH_EQUAL, FWP_BYTE_BLOB_TYPE, FWP_CONDITION_VALUE0_0 { byteBlob: app });
    // Any user can start this program, and put their own code in it, so it must be running as an administrator too.
    let admins = Descriptor::new(w!("O:SYG:SYD:(A;;CC;;;SY)(A;;CC;;;BA)"))?;
    let added = add(&both, 15, FWP_ACTION_PERMIT, &mut [ours, run_by(&mut admins.blob())]);
    unsafe { FwpmFreeMemory0((&raw mut app).cast()) };
    added?;
    add(&both, 14, FWP_ACTION_PERMIT, &mut [loopback(FWP_MATCH_FLAGS_ALL_SET)])?;
    // 13 is `allow_tunnel`.
    add(&both, 12, FWP_ACTION_BLOCK, &mut [port(FWPM_CONDITION_IP_REMOTE_PORT, 53)])?;
    add(&V4, 12, FWP_ACTION_BLOCK, &mut [to_net4(&mut net4(crate::tun::ip(0), 16))])?;

    let private = [([10, 0, 0, 0], 8), ([172, 16, 0, 0], 12), ([192, 168, 0, 0], 16), ([169, 254, 0, 0], 16), ([224, 0, 0, 0], 24), ([255; 4], 32)];
    let mut private = private.map(|(net, prefix)| net4(net.into(), prefix));
    add(&V4, 11, FWP_ACTION_PERMIT, &mut private.each_mut().map(to_net4))?;
    let mut private = [([0xfe, 0x80], 10), ([0xfc, 0], 7), ([0xff, 0], 8)].map(|([a, b], prefix)| {
        let mut net = FWP_V6_ADDR_AND_MASK { addr: [0; 16], prefixLength: prefix };
        (net.addr[0], net.addr[1]) = (a, b);
        net
    });
    let to_net6 = |net: &mut _| when(FWPM_CONDITION_IP_REMOTE_ADDRESS, FWP_MATCH_EQUAL, FWP_V6_ADDR_MASK, FWP_CONDITION_VALUE0_0 { v6AddrMask: net });
    add(&V6, 11, FWP_ACTION_PERMIT, &mut private.each_mut().map(to_net6))?;
    let udp = when(FWPM_CONDITION_IP_PROTOCOL, FWP_MATCH_EQUAL, FWP_UINT8, FWP_CONDITION_VALUE0_0 { uint8: IPPROTO_UDP as u8 });
    // Windows' own client for that runs as this user, and people can't. Its server may have a public address.
    let service = Descriptor::new(w!("O:SYG:SYD:(A;;CC;;;LS)"))?;
    let mut who = service.blob();
    let dhcp = &mut [udp, port(FWPM_CONDITION_IP_LOCAL_PORT, 68), port(FWPM_CONDITION_IP_REMOTE_PORT, 67), run_by(&mut who)];
    add(&V4, 11, FWP_ACTION_PERMIT, dhcp)?;
    add(&both, 0, FWP_ACTION_BLOCK, &mut [])?;
    debug_assert_eq!(n, EXIT.1);
    Ok(())
}

/// Filters that let nothing around the tunnel, and routes into it. The filters come first, and need no tunnel.
pub(crate) fn use_exit(name: &str, want: &Want) -> Result<()> {
    USING.store(true, Ordering::Relaxed);
    let engine = Engine::open(0)?;
    engine.at_once(|| {
        engine.remove(EXIT);
        engine.remove(BOOT);
        block_all(&engine)
    })?;
    if want.address.is_none() {
        return Ok(());
    }
    let index = index(name);
    allow_tunnel(index)?;
    for row in halves(index) {
        unsafe { CreateIpForwardEntry2(&row) }; // may be there
    }
    if !routed(index) {
        return Err("something else, such as another VPN, has the routes it needs".into());
    }
    tune(index, true)?;
    set_dns(name, true)
}

pub(crate) fn leave_exit(tun: Option<(&str, &Want)>) -> Result<()> {
    USING.store(false, Ordering::Relaxed);
    if let Some((name, _)) = tun {
        let index = index(name);
        for row in halves(index) {
            unsafe { DeleteIpForwardEntry2(&row) };
        }
        let _ = (tune(index, false), set_dns(name, false));
        if let Some(e) = &*OURS.lock().expect("nothing panics with it") {
            e.remove(TUNNEL);
        }
    }
    let engine = Engine::open(0)?;
    engine.at_once(|| {
        engine.remove(EXIT);
        engine.remove(BOOT);
        Ok(())
    })?;
    unsafe { FwpmSubLayerDeleteByKey0(engine.0, &key(EXIT, 0)) }; // unless the running device still has a filter in it
    if engine.has(EXIT)? || engine.has(BOOT)? { Err("Windows kept the filters that block traffic".into()) } else { Ok(()) }
}

pub(crate) fn exit_holds(name: &str, want: &Want) -> bool {
    let blocked = Engine::open(0).is_ok_and(|e| e.has(EXIT).unwrap_or(false));
    let allowed = || OURS.lock().expect("nothing panics with it").as_ref().is_some_and(|e| e.has(TUNNEL).unwrap_or(false));
    blocked && (want.address.is_none() || (allowed() && routed(index(name))))
}

pub(crate) fn close(_: &str, want: &Want) {
    // The interface goes with us, and `OURS` with the process.
    OURS.lock().expect("nothing panics with it").take();
    if !want.using {
        let _ = leave_exit(None);
    }
}

// ---- The packet filter ----

/// A session with Windows' packet filter (WFP).
struct Engine(HANDLE);

// SAFETY: a session can be used from any thread.
unsafe impl Send for Engine {}

/// Filters that go when we do, however that happens: they are about the interface, which goes too.
static OURS: std::sync::Mutex<Option<Engine>> = std::sync::Mutex::new(None);

/// Our four groups of filters, and how many each has. A group's layer has key 0 and its filters the ones after it.
type Group = (u8, u8);
/// Keeps other networks away from our addresses.
const GUARD: Group = (1, 2);
/// Lets nothing out but by the tunnel. Windows keeps these itself, over restarts too.
const EXIT: Group = (2, 24);
/// Lets the tunnel through the group before, whose layer these are in.
const TUNNEL: Group = (3, 4);
/// Lets nothing out from the first moment of a start until Windows has read `EXIT`, whose layer these are in, too.
const BOOT: Group = (4, 8);

fn key((group, _): Group, n: u8) -> GUID {
    GUID::from_u128(0x5b0d7c2e_9a41_4f63_8c1d_726966740000 | u128::from(group) << 8 | u128::from(n))
}

const V4: [GUID; 2] = [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4];
const V6: [GUID; 2] = [FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6];

/// One condition of a filter. All of a filter's have to hold, except that of several on one field any will do.
fn when(field: GUID, how: FWP_MATCH_TYPE, r#type: FWP_DATA_TYPE, value: FWP_CONDITION_VALUE0_0) -> FWPM_FILTER_CONDITION0 {
    FWPM_FILTER_CONDITION0 { fieldKey: field, matchType: how, conditionValue: FWP_CONDITION_VALUE0 { r#type, Anonymous: value } }
}

fn port(field: GUID, number: u16) -> FWPM_FILTER_CONDITION0 {
    when(field, FWP_MATCH_EQUAL, FWP_UINT16, FWP_CONDITION_VALUE0_0 { uint16: number })
}

fn loopback(how: FWP_MATCH_TYPE) -> FWPM_FILTER_CONDITION0 {
    when(FWPM_CONDITION_FLAGS, how, FWP_UINT32, FWP_CONDITION_VALUE0_0 { uint32: FWP_CONDITION_FLAG_IS_LOOPBACK })
}

fn net4(ip: Ipv4Addr, prefix: u8) -> FWP_V4_ADDR_AND_MASK {
    FWP_V4_ADDR_AND_MASK { addr: ip.into(), mask: u32::MAX << (32 - prefix) }
}

fn to_net4(net: &mut FWP_V4_ADDR_AND_MASK) -> FWPM_FILTER_CONDITION0 {
    when(FWPM_CONDITION_IP_REMOTE_ADDRESS, FWP_MATCH_EQUAL, FWP_V4_ADDR_MASK, FWP_CONDITION_VALUE0_0 { v4AddrMask: net })
}

fn on_tunnel(how: FWP_MATCH_TYPE, luid: &mut u64) -> FWPM_FILTER_CONDITION0 {
    when(FWPM_CONDITION_IP_LOCAL_INTERFACE, how, FWP_UINT64, FWP_CONDITION_VALUE0_0 { uint64: luid })
}

/// Programs of the users that a descriptor lets in.
fn run_by(who: &mut FWP_BYTE_BLOB) -> FWPM_FILTER_CONDITION0 {
    when(FWPM_CONDITION_ALE_USER_ID, FWP_MATCH_EQUAL, FWP_SECURITY_DESCRIPTOR_TYPE, FWP_CONDITION_VALUE0_0 { sd: who })
}

fn luid(index: u32) -> Result<u64> {
    let mut luid = 0u64;
    check("reading the interface", unsafe { ConvertInterfaceIndexToLuid(index, (&raw mut luid).cast()) })?;
    Ok(luid)
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { FwpmEngineClose0(self.0) };
    }
}

impl Engine {
    fn open(flags: u32) -> Result<Engine> {
        let session = FWPM_SESSION0 { displayData: Self::NAME, flags, txnWaitTimeoutInMSec: 5000, ..Default::default() };
        let mut engine = null_mut();
        let opened = unsafe { FwpmEngineOpen0(null(), RPC_C_AUTHN_DEFAULT as u32, null(), &session, &mut engine) };
        check("opening Windows' packet filter", opened)?;
        Ok(Engine(engine))
    }

    const NAME: FWPM_DISPLAY_DATA0 = FWPM_DISPLAY_DATA0 { name: w!("Riftdoor").cast_mut(), description: null_mut() };

    /// Makes all of the changes in one step, or none.
    fn at_once(&self, changes: impl FnOnce() -> Result<()>) -> Result<()> {
        check("changing the packet filter", unsafe { FwpmTransactionBegin0(self.0, 0) })?;
        if let Err(e) = changes() {
            unsafe { FwpmTransactionAbort0(self.0) };
            return Err(e);
        }
        check("changing the packet filter", unsafe { FwpmTransactionCommit0(self.0) })
    }

    fn layer(&self, group: Group) -> Result<()> {
        let flags = if group == EXIT { FWPM_SUBLAYER_FLAG_PERSISTENT } else { 0 };
        let layer = FWPM_SUBLAYER0 { subLayerKey: key(group, 0), displayData: Self::NAME, flags, weight: 0xffff, ..Default::default() };
        match unsafe { FwpmSubLayerAdd0(self.0, &layer, null_mut()) } {
            e if e == FWP_E_ALREADY_EXISTS as u32 => Ok(()),
            e => check("adding a layer of packet filters", e),
        }
    }

    /// Takes a group's filters away, those that are there. Another version may have made more.
    fn remove(&self, group: Group) {
        for n in 1..64 {
            unsafe { FwpmFilterDeleteByKey0(self.0, &key(group, n)) };
        }
    }

    /// Whether a group is there. Its last filter goes in last, and all go at once.
    fn has(&self, group: Group) -> Result<bool> {
        let mut filter = null_mut();
        let code = unsafe { FwpmFilterGetByKey0(self.0, &key(group, group.1), &mut filter) };
        if code == FWP_E_FILTER_NOT_FOUND as u32 {
            return Ok(false);
        }
        check("reading the packet filter", code)?;
        unsafe { FwpmFreeMemory0((&raw mut filter).cast()) };
        Ok(true)
    }

    /// Adds one filter to each of these places. Heavier filters come first, and the first that applies decides.
    fn add(&self, group: Group, n: &mut u8, places: &[GUID], weight: u8, action: u32, when: &mut [FWPM_FILTER_CONDITION0]) -> Result<()> {
        for place in places {
            *n += 1;
            let filter = FWPM_FILTER0 {
                filterKey: key(group, *n),
                displayData: Self::NAME,
                flags: match group {
                    EXIT => FWPM_FILTER_FLAG_PERSISTENT,
                    BOOT => FWPM_FILTER_FLAG_BOOTTIME,
                    _ => 0,
                },
                layerKey: *place,
                subLayerKey: key(if group == GUARD { GUARD } else { EXIT }, 0),
                weight: FWP_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_VALUE0_0 { uint8: weight } },
                numFilterConditions: when.len() as u32,
                filterCondition: when.as_mut_ptr(),
                action: FWPM_ACTION0 { r#type: action, ..Default::default() },
                ..Default::default()
            };
            check("adding a packet filter", unsafe { FwpmFilterAdd0(self.0, &filter, null_mut(), null_mut()) })?;
        }
        Ok(())
    }
}

// ---- The service ----

/// Has Windows run `riftdoor service` in the background, or stops that.
pub fn service(on: bool) -> Result<()> {
    let (sc, net, netsh) = (tool("sc.exe"), tool("net.exe"), tool("netsh.exe"));
    let exists = output(&sc, &["query", "riftdoor"]).is_ok();
    let admin = |e| format!("{e} ({})", state::AS_ROOT);
    let _ = output(&net, &["stop", "riftdoor"]); // waits until it has
    let _ = output(&netsh, &["advfirewall", "firewall", "delete", "rule", "name=Riftdoor"]);
    if !on {
        unsafe { WerRemoveExcludedApplication(w!("riftdoor.exe"), 1) };
        return if exists { Ok(output(&sc, &["delete", "riftdoor"]).map(drop).map_err(admin)?) } else { Ok(()) };
    }
    // Or a crash could leave the keys in one of Windows' error reports, which may go to Microsoft.
    if unsafe { WerAddExcludedApplication(w!("riftdoor.exe"), 1) } < 0 {
        eprintln!("Windows couldn't be told to leave Riftdoor out of its error reports");
    }
    // The system runs it, so it has to be a file that only administrators can change: this one, or a copy.
    let (mut exe, dir) = (std::env::current_exe()?, state::dir());
    let real = exe.canonicalize()?; // where a link leads, written in a way that not every program takes
    if real.parent() == Some(&dir.canonicalize()?) {
        exe = dir.join(real.file_name().unwrap_or_default());
    } else {
        state::write(&dir, "riftdoor.exe", &std::fs::read(&exe)?, 0o755)?;
        println!("Running a copy of {}, which others may be able to change. After an update, run `riftdoor install` again.", exe.display());
        exe = dir.join("riftdoor.exe");
    }
    let exe = exe.to_str().filter(|e| !e.contains('%')).ok_or("riftdoor is in a folder with an unusual name")?;
    let start = format!("\"{exe}\" service");
    let settings = ["riftdoor", "binPath=", &start, "start=", "auto", "depend=", "Tcpip/Nsi/BFE", "DisplayName=", "Riftdoor"];
    output(&sc, &[&[if exists { "config" } else { "create" }], &settings[..]].concat()).map_err(admin)?;
    output(&sc, &["description", "riftdoor", "Riftdoor private network"])?;
    // Again after 5 seconds, however it ended.
    output(&sc, &["failure", "riftdoor", "reset=", "0", "actions=", "restart/5000"])?;
    output(&sc, &["failureflag", "riftdoor", "1"])?;
    // Other devices find a direct path to us more often if Windows' firewall lets their first packet in.
    let rule = ["advfirewall", "firewall", "add", "rule", "name=Riftdoor", "dir=in", "action=allow", "protocol=udp"];
    output(&netsh, &[&rule[..], &[&format!("program={exe}")]].concat())?;
    output(&net, &["start", "riftdoor"]).map(drop)
}

static STATUS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static STOP: Notify = Notify::const_new();

fn report(state: SERVICE_STATUS_CURRENT_STATE, code: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWin32ExitCode: code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_STOP_PENDING { 20_000 } else { 0 },
    };
    unsafe { SetServiceStatus(STATUS.load(Ordering::Relaxed), &status) };
}

unsafe extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING, 0);
            STOP.notify_one();
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    STATUS.store(unsafe { RegisterServiceCtrlHandlerExW(w!("riftdoor"), Some(control), null()) }, Ordering::Relaxed);
    report(SERVICE_RUNNING, 0);
    let dir = state::dir();
    // A service has nowhere to print to.
    if let Ok(log) = File::options().append(true).create(true).open(dir.join("riftdoor.log")) {
        unsafe { SetStdHandle(STD_ERROR_HANDLE, log.into_raw_handle()) };
    }
    let run = || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async { node::run(dir, Tun::create()?, STOP.notified()).await })
    };
    let result = run();
    if let Err(e) = &result {
        eprintln!("riftdoor: {e}");
    }
    report(SERVICE_STOPPED, u32::from(result.is_err()));
}

/// `riftdoor service`, which only Windows' service manager can start.
pub fn serve() -> Result<()> {
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: w!("riftdoor").cast_mut(), lpServiceProc: Some(service_main) }, Default::default()];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err("Windows runs this one itself: use `riftdoor install`, or `riftdoor up` to run in this terminal".into());
    }
    Ok(())
}
