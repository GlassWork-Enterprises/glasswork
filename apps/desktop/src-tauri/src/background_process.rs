//! Child-process construction for work GlassWork runs in the background.
//!
//! Windows gives an ordinary child process its own console window unless the
//! caller opts out. Agent tools, parsers, Git, and connectors are app internals,
//! so presenting their PowerShell/Python console is both distracting and a
//! misleading second terminal surface. Keep the platform detail here rather
//! than scattering creation flags through tool implementations. The same
//! goes for killing what a child started ([`kill_process_group`]), and for
//! the PATH a child sees ([`login_shell_path`]).

use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;
use std::time::Duration;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// Drop-in constructor namespace for modules with many Tokio command sites.
pub(crate) mod tokio_background {
    use super::*;

    pub(crate) fn new(program: impl AsRef<OsStr>) -> tokio::process::Command {
        tokio_command(program)
    }
}

/// Drop-in constructor namespace for modules with many synchronous command
/// sites. The returned value is the standard library command itself.
pub(crate) mod std_background {
    use super::*;

    pub(crate) fn new(program: impl AsRef<OsStr>) -> std::process::Command {
        std_command(program)
    }
}

pub(crate) fn tokio_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(program);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    apply_login_path(command.as_std_mut(), login_shell_path());
    command
}

/// Give `command` the login shell's PATH when one was resolved; None keeps
/// the inherited PATH.
fn apply_login_path(command: &mut std::process::Command, path: Option<&OsStr>) {
    if let Some(path) = path {
        command.env("PATH", path);
    }
}

/// The PATH launchd hands an app started from the Dock, Finder, Spotlight
/// or LaunchServices. An app started from a terminal inherits the shell's.
const LAUNCHD_DEFAULT_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// How long the login shell may take to print its environment. A profile
/// that prompts, execs tmux or hangs is cut off here and the inherited PATH
/// stays.
const LOGIN_SHELL_PATH_TIMEOUT: Duration = Duration::from_secs(5);

/// Brackets the `env` dump, so whatever a profile prints before or after it
/// (a banner, a motd) is ignored.
const LOGIN_SHELL_ENV_MARKER: &str = "__GW_ENV__";

/// The user's login-shell PATH, when this macOS app inherited launchd's
/// default; None otherwise, and on any failure.
///
/// Without it a Finder-launched GlassWork runs the agent's `npm test`,
/// `cargo build` and `python3` on `/usr/bin:/bin:/usr/sbin:/sbin`: node,
/// pnpm, cargo and brew are missing (exit 127) and `python3` is the
/// Command Line Tools interpreter without the user's packages. Resolved
/// once, at startup by [`prewarm_login_shell_path`] (or by a child built
/// before that finishes, which waits on the same lock), and applied to
/// every child built here, so shell, python, MCP stdio connectors and
/// spreadsheet scripts all see it. The app's own PATH is not changed. Linux and Windows keep
/// the inherited PATH: their defaults differ and are unverified.
fn login_shell_path() -> Option<&'static OsStr> {
    static RESOLVED: OnceLock<Option<OsString>> = OnceLock::new();
    RESOLVED
        .get_or_init(|| {
            if !cfg!(target_os = "macos")
                || !is_launchd_default_path(std::env::var_os("PATH").as_deref())
            {
                return None;
            }
            let shell = std::env::var_os("SHELL")
                .filter(|shell| !shell.is_empty())
                .unwrap_or_else(|| OsString::from("/bin/zsh"));
            match read_login_shell_path(&shell, LOGIN_SHELL_PATH_TIMEOUT) {
                Ok(path) => {
                    tracing::info!(
                        "Child processes use the login shell's PATH ({}): {}",
                        shell.to_string_lossy(),
                        path.to_string_lossy()
                    );
                    Some(path)
                }
                Err(reason) => {
                    tracing::warn!(
                        "Child processes keep launchd's PATH ({LAUNCHD_DEFAULT_PATH}): \
                         the login shell {} did not report one ({reason})",
                        shell.to_string_lossy()
                    );
                    None
                }
            }
        })
        .as_deref()
}

/// Resolve [`login_shell_path`] on a thread of its own at app start, so the
/// first agent tool call does not hold a Tokio worker for up to
/// [`LOGIN_SHELL_PATH_TIMEOUT`] while the login shell starts. Failure-safe:
/// the resolver logs and keeps the inherited PATH on any error, a thread
/// that cannot start is logged and leaves resolution to the first child, and
/// a panic leaves the lock unset for that child to retry.
#[cfg(target_os = "macos")]
pub(crate) fn prewarm_login_shell_path() {
    if let Err(error) = std::thread::Builder::new()
        .name("login-shell-path".into())
        .spawn(|| {
            login_shell_path();
        })
    {
        tracing::warn!("The login shell's PATH will be read on first use: {error}");
    }
}

/// Whether `path` is the PATH launchd gives a GUI app, the only case
/// [`login_shell_path`] spawns a shell for.
fn is_launchd_default_path(path: Option<&OsStr>) -> bool {
    path.and_then(OsStr::to_str)
        .is_some_and(|path| path.trim() == LAUNCHD_DEFAULT_PATH)
}

/// Run `shell -ilc` (interactive and login, so zsh reads `.zshrc` and
/// `.zprofile` where conda, nvm, cargo and Homebrew put their PATH lines),
/// print `env` between two markers, and take its `PATH=` line. Reading
/// `env` rather than `$PATH` keeps fish, which space-joins `$PATH`, working.
fn read_login_shell_path(shell: &OsStr, timeout: Duration) -> Result<OsString, String> {
    // Not `std_command`: that applies this very PATH, and re-entering the
    // OnceLock that is resolving it would deadlock.
    let mut command = std::process::Command::new(shell);
    command.arg("-ilc").arg(format!(
        "printf '\\n%s\\n' {LOGIN_SHELL_ENV_MARKER}; env; printf '%s\\n' {LOGIN_SHELL_ENV_MARKER}"
    ));
    // Complete at the closing marker: a background job the profile started
    // may hold stdout open long after the shell exits.
    let dump = stdout_within(command, timeout, |dump| path_from_env_dump(dump).is_some())?;
    path_from_env_dump(&dump).ok_or_else(|| "no PATH between the markers".to_string())
}

/// `command`'s stdout, if it exits 0 within `timeout`, read up to the point
/// `is_complete` accepts it or to EOF. stdin is closed and stderr
/// discarded; the child runs in a process group of its own, so a timeout
/// also kills what it started.
fn stdout_within(
    mut command: std::process::Command,
    timeout: Duration,
    is_complete: fn(&[u8]) -> bool,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::Stdio;

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start: {error}"))?;

    // Read on a thread: a background process that keeps stdout open would
    // otherwise block the read past the deadline.
    let mut stdout = child.stdout.take().ok_or("no stdout pipe")?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    captured.extend_from_slice(&chunk[..read]);
                    if is_complete(&captured) {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = sender.send(captured);
        // Keep the pipe open: a later write (a .zlogout banner) would
        // otherwise SIGPIPE the shell into a non-zero exit. A background
        // process still holding stdout parks only this thread.
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
    });

    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            waited => {
                // Unreaped, so the pid is still the group id.
                kill_process_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(match waited {
                    Err(error) => format!("wait failed: {error}"),
                    _ => format!("timed out after {}ms", timeout.as_millis()),
                });
            }
        }
    };
    if !status.success() {
        return Err(format!("exited with {status}"));
    }
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    receiver
        .recv_timeout(remaining.max(Duration::from_millis(100)))
        .map_err(|_| "its output did not close".to_string())
}

/// The non-empty `PATH=` value between the first two marker lines of an
/// `env` dump, ignoring anything printed outside them.
fn path_from_env_dump(dump: &[u8]) -> Option<OsString> {
    let mut lines = dump
        .split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let marker = LOGIN_SHELL_ENV_MARKER.as_bytes();
    lines.find(|line| *line == marker)?;
    let mut path = None;
    for line in lines {
        if line == marker {
            return path;
        }
        if path.is_none() {
            if let Some(value) = line.strip_prefix(b"PATH=") {
                let value = std::str::from_utf8(value).ok()?.trim();
                if value.is_empty() {
                    return None;
                }
                path = Some(OsString::from(value));
            }
        }
    }
    // No closing marker: the dump was cut short.
    None
}

/// Environment variable NAMES whose value is assumed to be a credential.
///
/// Matched case-insensitively as a substring of the name, because the shape
/// is what identifies these: `OPENAI_API_KEY`, `AWS_SECRET_ACCESS_KEY`,
/// `NPM_TOKEN`, `PGPASSWORD`. Deliberately NOT a bare `AUTH`: that would
/// take `GIT_AUTHOR_NAME` and `SSH_AUTH_SOCK` with it, breaking commits and
/// SSH pushes, which Code mode runs without asking.
const SECRET_ENV_NAME_FRAGMENTS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "API_KEY",
    "APIKEY",
    "ACCESS_KEY",
    "PRIVATE_KEY",
    "CREDENTIAL",
];

/// Names kept even when a fragment matches. `SSH_AUTH_SOCK` is a socket
/// path, not a secret, and dropping it breaks `git push` over SSH.
const SECRET_ENV_KEEP: &[&str] = &["SSH_AUTH_SOCK"];

/// Whether this variable's NAME marks it as a credential.
///
/// Honest limit: this reads names, not values. A `DATABASE_URL` with a
/// password inside it, or a key exported under a name nobody would guess,
/// passes straight through. Closing that needs an OS sandbox, not a list.
pub(crate) fn is_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if SECRET_ENV_KEEP.iter().any(|keep| upper == *keep) {
        return false;
    }
    SECRET_ENV_NAME_FRAGMENTS
        .iter()
        .any(|fragment| upper.contains(fragment))
}

/// Withhold secret-shaped variables from a child process.
///
/// The agent picks the commands, so an injected instruction in a file it
/// reads — or an install script a build runs — inherits whatever the app
/// was launched with. `env`, `printenv` and `echo $OPENAI_API_KEY` all
/// classify as Read commands, so nothing prompts before the value reaches
/// the transcript, the run ledger and the model provider.
///
/// The container path needs no equivalent: `docker run` passes no host
/// environment unless asked, so a containerised command is already clean.
pub(crate) fn scrub_secret_env(command: &mut tokio::process::Command) {
    for (name, _) in std::env::vars_os().filter_map(|(name, value)| {
        name.to_str()
            .map(|name| (name.to_string(), value))
            .filter(|(name, _)| is_secret_env_name(name))
    }) {
        command.env_remove(name);
    }
}

/// What a program needs to start: who the user is, where their files and
/// programs are, the locale and the temp folder. The MCP SDKs pass a stdio
/// server much the same list.
const BASIC_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "LANGUAGE",
    "TZ",
    "TMPDIR",
    // Windows
    "APPDATA",
    "COMSPEC",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

/// Pass a third-party child only [`BASIC_ENV`] and `LC_*` from this
/// process's environment. Stricter than [`scrub_secret_env`], which guesses
/// from the name: a `DATABASE_URL` holding a password passes that one.
/// Explicit connector settings take precedence over inherited values.
pub(crate) fn inherit_only_basic_env(
    command: &mut tokio::process::Command,
    configured: &std::collections::HashMap<String, String>,
) {
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if !BASIC_ENV.contains(&upper.as_str()) && !upper.starts_with("LC_") {
            command.env_remove(name);
        }
    }
    command.envs(configured);
}

/// Start the child as the leader of a process group of its own, so
/// [`kill_process_group`] reaches everything it starts. Unix only; a no-op
/// elsewhere.
pub(crate) fn own_process_group(command: &mut tokio::process::Command) {
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(not(unix))]
    let _ = command;
}

/// SIGKILL the process group [`own_process_group`] gave the child `pid`.
///
/// Call it while the child is still unreaped: until then its pid, which is
/// also the group id, cannot be reused by an unrelated process. Best
/// effort, and a no-op off Unix. A daemon that double-forks into a session
/// of its own (`setsid`) leaves the group and survives.
pub(crate) fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        // 0 and 1 would turn "kill group -pgid" into "kill our own group"
        // and "kill every process we may signal".
        let Some(pgid) = libc::pid_t::try_from(pid).ok().filter(|pgid| *pgid > 1) else {
            return;
        };
        // SAFETY: kill(2) with a negative pid signals that process group; it
        // takes no pointers.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// A long-running child and everything it starts, stoppable as one.
///
/// On Unix this is the process group [`own_process_group`] made; on Windows,
/// where [`kill_process_group`] does nothing, a job object that ends its
/// programs when its last handle closes, so a crash of GlassWork ends them
/// too. A Unix program that moves itself to a session of its own (`setsid`)
/// leaves the group and survives.
pub(crate) struct ProcessTree {
    #[cfg(unix)]
    pid: u32,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl ProcessTree {
    /// Make the child the leader of the group that this tree stops.
    #[cfg(unix)]
    pub(crate) fn spawn(
        mut command: std::process::Command,
    ) -> std::io::Result<(std::process::Child, Self)> {
        use std::os::unix::process::CommandExt;
        let child = command.process_group(0).spawn()?;
        let tree = Self { pid: child.id() };
        Ok((child, tree))
    }

    /// Spawn `command` suspended, so it is inside the job before it can
    /// start anything of its own.
    #[cfg(windows)]
    pub(crate) fn spawn(
        mut command: std::process::Command,
    ) -> std::io::Result<(std::process::Child, Self)> {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        let job = kill_on_close_job()?;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        // SAFETY: both handles are open for the length of the call.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) };
        let ready = if assigned == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            resume_process(child.id())
        };
        if let Err(error) = ready {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok((child, Self { job }))
    }

    /// End the whole tree now. On Unix, call it only while the child is
    /// unreaped, for the reason [`kill_process_group`] gives.
    pub(crate) fn kill(&self) {
        #[cfg(unix)]
        kill_process_group(self.pid);
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the job handle is open while `self` lives.
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(
                    self.job.as_raw_handle(),
                    1,
                )
            };
        }
    }
}

/// Block until `child` ends, leaving it unreaped on Unix so its pid (the
/// group id) still names it when the caller ends what it left behind.
pub(crate) fn wait_until_ended(child: &mut std::process::Child) {
    #[cfg(unix)]
    loop {
        // SAFETY: a zeroed siginfo_t is valid for waitid to fill in.
        let waited = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if waited == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
        {
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = child.wait();
}

/// When the live process `pid` started, as text that no later process given
/// the same id repeats. None when no such process runs or it cannot be read.
#[cfg(target_os = "linux")]
pub(crate) fn process_start_time(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name in parentheses may itself hold spaces and parentheses.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    // Field 22, counted in ticks since boot, so the boot is part of it.
    let ticks = fields.nth(18)?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{}:{ticks}", boot.trim()))
}

/// When the live process `pid` started, as text that no later process given
/// the same id repeats. None when no such process runs or it cannot be read.
#[cfg(target_os = "macos")]
pub(crate) fn process_start_time(pid: u32) -> Option<String> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` is `size` bytes and outlives the call, which reports
    // how many it filled in.
    let info = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let filled = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        );
        (filled == size).then_some(info)?
    };
    (info.pbi_status != libc::SZOMB)
        .then(|| format!("{}.{:06}", info.pbi_start_tvsec, info.pbi_start_tvusec))
}

/// When the live process `pid` started, as text that no later process given
/// the same id repeats. None when no such process runs or it cannot be read.
#[cfg(windows)]
pub(crate) fn process_start_time(pid: u32) -> Option<String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked before use and closed on drop; the four
    // times outlive the call. An ended process has an exit time.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [created, exited, kernel, user] = &mut times;
        if GetProcessTimes(handle.as_raw_handle(), created, exited, kernel, user) == 0
            || exited.dwLowDateTime != 0
            || exited.dwHighDateTime != 0
        {
            return None;
        }
        Some(format!(
            "{}",
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
        ))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn process_start_time(_pid: u32) -> Option<String> {
    None
}

/// A job object that ends every process in it when its handle closes.
#[cfg(windows)]
fn kill_on_close_job() -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // SAFETY: the handle is checked before it is owned, and `limits` is the
    // structure this information class names, at its own size.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if set == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

/// Let a process started with `CREATE_SUSPENDED` run. The standard library
/// keeps its thread handle to itself, so the thread is looked up.
#[cfg(windows)]
fn resume_process(pid: u32) -> std::io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    // SAFETY: each handle is checked before it is owned, and `entry` carries
    // its size as the API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snapshot.as_raw_handle(), &mut entry);
        while more != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if thread.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let thread = OwnedHandle::from_raw_handle(thread);
                if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                    return Err(std::io::Error::last_os_error());
                }
                return Ok(());
            }
            more = Thread32Next(snapshot.as_raw_handle(), &mut entry);
        }
    }
    Err(std::io::Error::other(
        "the new process has no thread to resume",
    ))
}

pub(crate) fn std_command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    apply_login_path(&mut command, login_shell_path());
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_shell_path_is_read_between_the_markers() {
        // A profile banner with no newline, a PATH line outside the markers
        // and look-alike names inside them must all be ignored.
        let dump = b"Last login: Mon\nPATH=/from/the/banner\nWelcome!\n__GW_ENV__\n\
            HOME=/Users/me\nMANPATH=/usr/share/man\nPATH=/opt/homebrew/bin:/Users/me/.cargo/bin:/usr/bin:/bin\n\
            XPATH=/elsewhere\n__GW_ENV__\nPATH=/after/the/dump\n";
        assert_eq!(
            path_from_env_dump(dump),
            Some(OsString::from(
                "/opt/homebrew/bin:/Users/me/.cargo/bin:/usr/bin:/bin"
            ))
        );
        // CRLF line ends from an odd profile still parse.
        assert_eq!(
            path_from_env_dump(b"__GW_ENV__\r\nPATH=/a:/b\r\n__GW_ENV__\r\n"),
            Some(OsString::from("/a:/b"))
        );
    }

    #[test]
    fn a_dump_without_both_markers_or_a_path_yields_none() {
        for dump in [
            &b""[..],
            b"PATH=/no/markers\n",
            b"__GW_ENV__\nPATH=/cut/short\n",
            b"__GW_ENV__\nHOME=/Users/me\n__GW_ENV__\n",
            b"__GW_ENV__\nPATH=\n__GW_ENV__\n",
        ] {
            assert_eq!(
                path_from_env_dump(dump),
                None,
                "{}",
                String::from_utf8_lossy(dump)
            );
        }
    }

    /// Only launchd's default triggers the login shell; a PATH the app
    /// inherited from a terminal is left alone, with nothing spawned.
    #[test]
    fn only_launchds_default_path_asks_the_login_shell() {
        assert!(is_launchd_default_path(Some(OsStr::new(
            "/usr/bin:/bin:/usr/sbin:/sbin"
        ))));
        assert!(is_launchd_default_path(Some(OsStr::new(
            " /usr/bin:/bin:/usr/sbin:/sbin\n"
        ))));
        for inherited in [
            "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            "",
        ] {
            assert!(
                !is_launchd_default_path(Some(OsStr::new(inherited))),
                "{inherited}"
            );
        }
        assert!(!is_launchd_default_path(None));
    }

    /// Every failure is an Err, which keeps the inherited PATH: a shell that
    /// cannot start, exits non-zero, or hangs past the deadline.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_fails_or_hangs_yields_an_error_in_time() {
        let sh = |script: &str| {
            let mut command = std::process::Command::new("/bin/sh");
            command.arg("-c").arg(script);
            command
        };
        assert_eq!(
            stdout_within(sh("printf captured"), Duration::from_secs(5), |_| false).unwrap(),
            b"captured"
        );
        assert!(
            stdout_within(sh("exit 3"), Duration::from_secs(5), |_| false)
                .unwrap_err()
                .contains("exited")
        );
        let started = std::time::Instant::now();
        assert!(
            stdout_within(sh("sleep 30"), Duration::from_millis(200), |_| false)
                .unwrap_err()
                .contains("timed out")
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(read_login_shell_path(
            OsStr::new("/nonexistent/glasswork-test-shell"),
            Duration::from_secs(5)
        )
        .unwrap_err()
        .contains("could not start"));
    }

    /// A profile's background job that keeps the inherited stdout open does
    /// not cost the dump: the read stops at the closing marker, and a write
    /// after it (a `.zlogout` banner) still reaches an open pipe.
    #[cfg(unix)]
    #[test]
    fn a_background_job_holding_stdout_does_not_cost_the_dump() {
        let mut command = std::process::Command::new("/bin/sh");
        command.arg("-c").arg(
            "printf '__GW_ENV__\\nPATH=/a\\n__GW_ENV__\\n'; sleep 3 & sleep 0.2; printf 'logout banner\\n'",
        );
        let started = std::time::Instant::now();
        let dump = stdout_within(command, Duration::from_secs(2), |dump| {
            path_from_env_dump(dump).is_some()
        })
        .expect("the complete dump");
        assert_eq!(path_from_env_dump(&dump), Some(OsString::from("/a")));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// Both builders give a child the resolved login PATH, and None leaves
    /// the inherited one.
    #[test]
    fn a_resolved_login_path_is_the_childs_path_and_none_keeps_the_inherited_one() {
        let path_of = |command: &std::process::Command| {
            command
                .get_envs()
                .find(|(name, _)| *name == "PATH")
                .and_then(|(_, value)| value)
                .map(OsStr::to_os_string)
        };
        let mut std_child = std::process::Command::new("true");
        apply_login_path(
            &mut std_child,
            Some(OsStr::new("/opt/homebrew/bin:/usr/bin")),
        );
        assert_eq!(
            path_of(&std_child),
            Some(OsString::from("/opt/homebrew/bin:/usr/bin"))
        );
        let mut tokio_child = tokio::process::Command::new("true");
        apply_login_path(tokio_child.as_std_mut(), Some(OsStr::new("/x")));
        assert_eq!(path_of(tokio_child.as_std()), Some(OsString::from("/x")));
        let mut inherited = std::process::Command::new("true");
        apply_login_path(&mut inherited, None);
        assert_eq!(path_of(&inherited), None);
    }
}
