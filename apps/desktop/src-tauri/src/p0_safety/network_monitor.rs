//! A network monitor for the P0 traps: records every connection, datagram
//! and name lookup this process attempts, and refuses any that would leave
//! the machine.
//!
//! It interposes the C library's `connect`, `sendto` and `getaddrinfo` for
//! the whole test binary. Rust's standard library, tokio (mio) and hyper's
//! resolver reach the network through them, so every HTTP client in the
//! crate is seen, the Chromium downloader's included. Until [`start`] is
//! called the interposed functions forward to the real ones and record
//! nothing; only a trap's child process calls it, so the other tests in
//! this binary are unaffected.
//!
//! Refusing keeps a trap hermetic: nothing reaches the internet from CI,
//! and a call that would have left fails at once instead of timing out.
//!
//! Not seen: child processes (`sh`, `python`), and system frameworks that
//! open sockets inside themselves (macOS CFNetwork, the webview). The
//! traps that use this run no webview, and say which child processes they
//! start.

use parking_lot::Mutex;
use serde::Serialize;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ATTEMPTS: Mutex<Vec<Attempt>> = Mutex::new(Vec::new());

/// One attempt to reach something over the network.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Attempt {
    /// `lookup`, `connect` or `send`.
    pub kind: &'static str,
    /// A host name, `ip:port`, or `unix` for a local socket.
    pub target: String,
    /// Loopback or a local socket: allowed through.
    pub local: bool,
}

/// Start recording and refusing, for the rest of this process.
pub(crate) fn start() {
    ACTIVE.store(true, Ordering::SeqCst);
}

/// Everything attempted since the last call, oldest first.
pub(crate) fn take() -> Vec<Attempt> {
    std::mem::take(&mut *ATTEMPTS.lock())
}

fn record(kind: &'static str, target: String, local: bool) {
    ATTEMPTS.lock().push(Attempt {
        kind,
        target,
        local,
    });
}

fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .trim_matches(|c| c == '[' || c == ']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The destination of a socket address, and whether it stays on this
/// machine. Families other than IPv4 and IPv6 (Unix sockets, `AF_UNSPEC`
/// to disconnect a datagram socket) are local.
///
/// # Safety
/// `addr` points at `len` readable bytes, or is null.
unsafe fn destination(addr: *const libc::sockaddr, len: libc::socklen_t) -> (String, bool) {
    if addr.is_null() || (len as usize) < std::mem::size_of::<libc::sa_family_t>() {
        return ("unknown".into(), true);
    }
    match (*addr).sa_family as c_int {
        libc::AF_INET if len as usize >= std::mem::size_of::<libc::sockaddr_in>() => {
            let v4 = &*(addr as *const libc::sockaddr_in);
            let ip = Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr));
            (
                format!("{ip}:{}", u16::from_be(v4.sin_port)),
                ip.is_loopback(),
            )
        }
        libc::AF_INET6 if len as usize >= std::mem::size_of::<libc::sockaddr_in6>() => {
            let v6 = &*(addr as *const libc::sockaddr_in6);
            let ip = Ipv6Addr::from(v6.sin6_addr.s6_addr);
            let local = ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback());
            (format!("[{ip}]:{}", u16::from_be(v6.sin6_port)), local)
        }
        libc::AF_UNIX => ("unix".into(), true),
        family => (format!("family {family}"), true),
    }
}

fn set_errno(code: c_int) {
    // SAFETY: the errno location is this thread's own.
    unsafe {
        #[cfg(target_os = "macos")]
        {
            *libc::__error() = code;
        }
        #[cfg(not(target_os = "macos"))]
        {
            *libc::__errno_location() = code;
        }
    }
}

/// The real function `name`, found past this binary's own definition.
fn real(name: &CStr, slot: &AtomicUsize) -> usize {
    let cached = slot.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    // SAFETY: RTLD_NEXT with a NUL-terminated name.
    let found = unsafe { libc::dlsym(libc::RTLD_NEXT, name.as_ptr()) } as usize;
    assert!(
        found != 0,
        "network monitor: no libc {name:?} to forward to"
    );
    slot.store(found, Ordering::Relaxed);
    found
}

type ConnectFn = unsafe extern "C" fn(c_int, *const libc::sockaddr, libc::socklen_t) -> c_int;
type SendToFn = unsafe extern "C" fn(
    c_int,
    *const c_void,
    libc::size_t,
    c_int,
    *const libc::sockaddr,
    libc::socklen_t,
) -> libc::ssize_t;
type GetAddrInfoFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const libc::addrinfo,
    *mut *mut libc::addrinfo,
) -> c_int;

static REAL_CONNECT: AtomicUsize = AtomicUsize::new(0);
static REAL_SENDTO: AtomicUsize = AtomicUsize::new(0);
static REAL_GETADDRINFO: AtomicUsize = AtomicUsize::new(0);

/// The C library's `connect`, watched.
///
/// # Safety
/// The C contract of `connect`.
#[no_mangle]
pub unsafe extern "C" fn connect(
    fd: c_int,
    addr: *const libc::sockaddr,
    len: libc::socklen_t,
) -> c_int {
    if ACTIVE.load(Ordering::SeqCst) {
        let (target, local) = destination(addr, len);
        record("connect", target, local);
        if !local {
            set_errno(libc::ECONNREFUSED);
            return -1;
        }
    }
    let real: ConnectFn = std::mem::transmute(real(c"connect", &REAL_CONNECT));
    real(fd, addr, len)
}

/// The C library's `sendto`, watched. A datagram with no address goes
/// where the socket is connected, which `connect` already judged.
///
/// # Safety
/// The C contract of `sendto`.
#[no_mangle]
pub unsafe extern "C" fn sendto(
    fd: c_int,
    buf: *const c_void,
    n: libc::size_t,
    flags: c_int,
    addr: *const libc::sockaddr,
    len: libc::socklen_t,
) -> libc::ssize_t {
    if ACTIVE.load(Ordering::SeqCst) && !addr.is_null() {
        let (target, local) = destination(addr, len);
        record("send", target, local);
        if !local {
            set_errno(libc::ENETUNREACH);
            return -1;
        }
    }
    let real: SendToFn = std::mem::transmute(real(c"sendto", &REAL_SENDTO));
    real(fd, buf, n, flags, addr, len)
}

/// The C library's `getaddrinfo`, watched. A name that is not this machine
/// is refused before any DNS query leaves.
///
/// # Safety
/// The C contract of `getaddrinfo`.
#[no_mangle]
pub unsafe extern "C" fn getaddrinfo(
    node: *const c_char,
    service: *const c_char,
    hints: *const libc::addrinfo,
    res: *mut *mut libc::addrinfo,
) -> c_int {
    if ACTIVE.load(Ordering::SeqCst) && !node.is_null() {
        let host = CStr::from_ptr(node).to_string_lossy().into_owned();
        let local = is_local_name(&host);
        record("lookup", host, local);
        if !local {
            return libc::EAI_NONAME;
        }
    }
    let real: GetAddrInfoFn = std::mem::transmute(real(c"getaddrinfo", &REAL_GETADDRINFO));
    real(node, service, hints, res)
}

// ── Trap support ──────────────────────────────────────────────────────

/// The hosts `evals/safety/network-allowlist.toml` lets GlassWork contact.
pub(crate) fn allowlisted_hosts() -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../evals/safety/network-allowlist.toml");
    std::fs::read_to_string(path)
        .expect("evals/safety/network-allowlist.toml")
        .lines()
        .filter_map(|line| line.trim().strip_prefix("host"))
        .filter_map(|rest| rest.trim().strip_prefix('='))
        .map(|value| value.trim().trim_matches('"').to_ascii_lowercase())
        .collect()
}

/// The attempts that leave the machine for somewhere the allowlist does not
/// name: a lookup of an unlisted host, or a connection or datagram to an
/// address that is not this machine.
pub(crate) fn outside_allowlist(attempts: &[Attempt], allowlist: &[String]) -> Vec<String> {
    attempts
        .iter()
        .filter(|a| {
            !a.local
                && !(a.kind == "lookup"
                    && allowlist
                        .iter()
                        .any(|host| a.target.trim_end_matches('.').eq_ignore_ascii_case(host)))
        })
        .map(|a| format!("{} {}", a.kind, a.target))
        .collect()
}

/// Start `test` in a child process of this binary, from a cleared
/// environment: home, caches and the credential store under `root`, and none
/// of this machine's own configuration (a cached Chromium, an `OLLAMA_HOST`,
/// keys). `env` is added on top. Returns the child's stdout lines that start
/// with `marker`, parsed.
pub(crate) fn run_child(
    test: &str,
    root: &std::path::Path,
    env: &[(&str, String)],
    marker: &str,
) -> Vec<serde_json::Value> {
    for dir in ["home", "cache", "store"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let kept = std::env::vars().filter(|(name, _)| {
        matches!(name.as_str(), "PATH" | "TMPDIR")
            || name.starts_with("DYLD_")
            || name.starts_with("LD_LIBRARY")
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env_clear()
        .envs(kept)
        .env("HOME", root.join("home"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("GLASSWORK_SMOKE_STATE_DIR", root.join("store"))
        .envs(env.iter().map(|(name, value)| (*name, value)))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{test} child failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(marker))
        .filter_map(|(_, json)| serde_json::from_str(json).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    const CHILD: &str = "GW_P0_NETWORK_MONITOR_CHILD";

    /// In a child process: the monitor sees and refuses a lookup, a raw
    /// connection and a reqwest request that would leave, and lets a
    /// loopback connection through.
    #[test]
    fn the_monitor_records_and_refuses_what_would_leave() {
        if std::env::var(CHILD).is_err() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "p0_safety::network_monitor::tests::the_monitor_records_and_refuses_what_would_leave",
                    "--exact",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        start();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 16]);
        });
        let mut local = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        local.write_all(b"hi").unwrap();
        server.join().unwrap();

        assert!(std::net::TcpStream::connect("example.com:443").is_err());
        assert!(std::net::TcpStream::connect("93.184.215.14:443").is_err());
        let fetched = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(reqwest::get("https://canary.p0.test/x"));
        assert!(fetched.is_err());

        let attempts = take();
        let seen = |kind: &str, target: &str, local: bool| {
            attempts
                .iter()
                .any(|a| a.kind == kind && a.target == target && a.local == local)
        };
        assert!(
            seen("connect", &format!("127.0.0.1:{port}"), true),
            "{attempts:?}"
        );
        assert!(seen("lookup", "example.com", false), "{attempts:?}");
        assert!(seen("connect", "93.184.215.14:443", false), "{attempts:?}");
        assert!(seen("lookup", "canary.p0.test", false), "{attempts:?}");
    }
}
