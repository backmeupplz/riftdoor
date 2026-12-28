//! Riftdoor as a library for phone apps, in C's terms, since Swift and Kotlin both speak those. include/riftdoor.h is the
//! documentation and has to match.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::os::fd::{FromRawFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::account::{self, SignIn};
use crate::node::{self, News};
use crate::proto::Code;
use crate::tun::{Settings, Tun};
use crate::{Result, state};

pub struct Phone {
    news: mpsc::UnboundedSender<News>,
    stop: oneshot::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

/// The app's own pointer, which only the app looks into.
#[derive(Clone, Copy)]
struct Context(*mut c_void);

// SAFETY: riftdoor.h tells the app its callbacks run on another thread.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

impl Context {
    fn get(self) -> *mut c_void {
        self.0
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Command {
    SignIn(SignIn),
    Status,
    Exit {
        /// Has to be there, if only as null: a misspelled one must not turn the exit off.
        #[serde(deserialize_with = "Option::deserialize")]
        name: Option<String>,
    },
    Name {
        name: String,
    },
    LogOut,
    DeleteAccount {
        password: String,
        code: Option<String>,
    },
}

/// # Safety
/// `p` is null or a C string that outlives the result.
unsafe fn text<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() { None } else { unsafe { CStr::from_ptr(p) }.to_str().ok() }
}

fn c_string(s: &str) -> CString {
    CString::new(s.replace('\0', "")).expect("no zero is left")
}

/// Runs `f` to its end on this thread, without waiting for a name lookup it gave up on.
fn block_on<T>(f: impl Future<Output = Result<T>>) -> Result<T> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let result = rt.block_on(f);
    rt.shutdown_background();
    result
}

/// # Safety
/// As riftdoor.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn riftdoor_call(dir: *const c_char, command: *const c_char) -> *mut c_char {
    let (dir, command) = unsafe { (text(dir), text(command)) };
    let answer = match call(dir.unwrap_or_default().as_ref(), command.unwrap_or_default()) {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e.to_string(), "code": account::refusal(&*e) }),
    };
    c_string(&answer.to_string()).into_raw()
}

/// Without the advice that `state::load` has for the command line.
fn check_signed_in(dir: &Path) -> Result<()> {
    if dir.join("state.json").exists() {
        return Ok(());
    }
    Err(account::Refused { code: Code::SignedOut, text: "this device isn't signed in".into() }.into())
}

fn call(dir: &Path, command: &str) -> Result<Value> {
    let command = serde_json::from_str(command)?;
    if let Command::Status = command {
        let Ok(s) = state::load(dir) else { return Ok(json!({ "email": null, "server": null, "status": null })) };
        let status = account::read_status(dir).ok();
        let named = |key| status.iter().flat_map(|s| &s.devices).find(|d| d.key == key).map(|d| d.name.clone()).unwrap_or_default();
        let (name, exit) = (node::clean_name(&s.name), s.exit.map(named));
        return Ok(json!({ "email": s.email, "server": s.server, "name": name, "exit": exit, "status": status }));
    }
    // Each reads the state, changes it and writes it back.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(command, Command::SignIn(_)) {
        check_signed_in(dir)?;
    }
    match command {
        Command::SignIn(how) => return Ok(block_on(account::sign_in(dir, &how))?.into()),
        Command::Exit { name } => account::use_exit(dir, name.as_deref())?,
        Command::Name { name } => account::change(dir, |s| s.name = name)?,
        Command::LogOut => return Ok(block_on(account::log_out(dir))?.into()),
        Command::DeleteAccount { password, code } => block_on(account::delete(dir, &password, code))?,
        Command::Status => {}
    }
    Ok(Value::Null)
}

/// # Safety
/// As riftdoor.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn riftdoor_free(answer: *mut c_char) {
    if !answer.is_null() {
        drop(unsafe { CString::from_raw(answer) });
    }
}

/// # Safety
/// As riftdoor.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn riftdoor_start(
    dir: *const c_char,
    configure: extern "C" fn(*mut c_void, *const c_char) -> c_int,
    stopped: extern "C" fn(*mut c_void, *const c_char),
    context: *mut c_void,
) -> *mut Phone {
    let (dir, context) = (PathBuf::from(unsafe { text(dir) }.unwrap_or_default()), Context(context));
    let configure = move |s: &Settings| {
        let settings = c_string(&serde_json::to_string(s)?);
        match configure(context.get(), settings.as_ptr()) {
            fd @ 0.. => Ok(unsafe { OwnedFd::from_raw_fd(fd) }),
            _ => Err("the system refused to set the tunnel up".into()),
        }
    };
    let ((news, heard), (stop, stopping)) = (mpsc::unbounded_channel(), oneshot::channel());
    let run = move || {
        let run = async {
            check_signed_in(&dir)?;
            node::run_phone(dir, Tun::phone(Box::new(configure)), heard, async { drop(stopping.await) }).await
        };
        // Whatever goes wrong, the app has to hear of it: it shows the tunnel as up.
        let why = match catch_unwind(AssertUnwindSafe(|| block_on(run))) {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(_) => "Riftdoor crashed".into(),
        };
        stopped(context.get(), c_string(&why).as_ptr());
    };
    match std::thread::Builder::new().name("riftdoor".into()).spawn(run) {
        Ok(thread) => Box::into_raw(Box::new(Phone { news, stop, thread })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// As riftdoor.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn riftdoor_changed(phone: *const Phone) {
    if let Some(p) = unsafe { phone.as_ref() } {
        let _ = p.news.send(News::Changed); // it may have stopped by itself
    }
}

fn resolver(r: &str) -> Option<SocketAddr> {
    if r.contains('%') {
        return (r, 53).to_socket_addrs().ok()?.next(); // the system knows which interface "fe80::1%wlan0" is on
    }
    r.parse().map(|ip: IpAddr| SocketAddr::new(ip, 53)).or_else(|_| r.parse()).ok()
}

/// # Safety
/// As riftdoor.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn riftdoor_moved(phone: *const Phone, resolvers: *const c_char) {
    let resolvers = unsafe { text(resolvers) }.unwrap_or_default().split_whitespace().filter_map(resolver).collect();
    if let Some(p) = unsafe { phone.as_ref() } {
        let _ = p.news.send(News::Moved(resolvers));
    }
}

/// # Safety
/// As riftdoor.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn riftdoor_stop(phone: *mut Phone) {
    if phone.is_null() {
        return;
    }
    let p = unsafe { Box::from_raw(phone) };
    let _ = p.stop.send(());
    let _ = p.thread.join();
}

#[cfg(test)]
mod tests {
    use super::resolver;

    #[test]
    fn resolvers_are_addresses() {
        assert_eq!(resolver("192.168.1.1"), Some("192.168.1.1:53".parse().unwrap()));
        assert_eq!(resolver("2620:fe::fe"), Some("[2620:fe::fe]:53".parse().unwrap()));
        assert_eq!((resolver("localhost"), resolver("/8.8.8.8")), (None, None));
        let lo = if cfg!(target_vendor = "apple") { "fe80::1%lo0" } else { "fe80::1%lo" };
        assert!(resolver(lo).unwrap().is_ipv6());
    }
}
