//! The pinned headless-Chromium pipeline.
//!
//! ONE browser, built for TWO consumers. Today it draws charts
//! ([`crate::chart_render`]); next it prints born-native decks to PDF, which
//! is the decision this implements the first half of (master plan, "HTML ->
//! PDF export"). Nothing below this line knows what a chart is — a consumer
//! supplies a [`PageSpec`] describing a self-contained document and then
//! evaluates JavaScript in it. `Page.printToPDF` is one more command on the
//! same worker when export needs it.
//!
//! # Why a dedicated thread with its own runtime
//!
//! chromiumoxide is async and its `Handler` future must be polled for the
//! browser to make progress, while the callers here — the sheet rasterizer
//! and the agent tools — are ordinary synchronous Rust that may already be
//! running inside a Tauri command's runtime. Blocking on a nested runtime
//! from inside one panics, so the browser lives on its own thread with its
//! own runtime and this module's API stays SYNCHRONOUS. That is also what
//! lets `cargo test` drive it without every test becoming `#[tokio::test]`.
//!
//! # Degrade, never block
//!
//! The verify loop is supposed to be cheap enough to run after every batch.
//! So a missing browser is a RESULT, not a wait: [`HeadlessError::Unavailable`]
//! carries the [`ChromiumStatus`] and the caller falls back to whatever it
//! draws without pixels. A call that does reach the browser waits at most
//! [`JOB_TIMEOUT`] in total — queueing behind other calls included — and a
//! browser that stops answering is killed and relaunched, not waited on.

pub mod chromium;
#[cfg(test)]
pub(crate) mod test_support;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::page::PrintToPdfParams;
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use crossbeam_channel::{Receiver, RecvTimeoutError, SendTimeoutError, Sender};
use futures::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use chromium::ChromiumStatus;

/// How long one call may take — waiting its turn plus the work — before the
/// caller gets its fallback. Generous because it covers a cold browser
/// launch plus loading a ~1.2 MB bundle, and stingy enough that a wedged
/// browser cannot hang a tool call.
pub const JOB_TIMEOUT: Duration = Duration::from_secs(30);

/// Shut the browser down after this long with nothing to do. A verify loop
/// makes bursts of calls; keeping ~300 MB resident between them for the
/// rest of the session is the kind of cost nobody notices until they do.
const IDLE_SHUTDOWN: Duration = Duration::from_secs(120);

/// How long a browser gets to quit when asked before it is killed. A
/// healthy Chromium exits ~55 ms after SIGTERM and its helpers follow it
/// within ~200 ms even when it is SIGKILLed (both measured 2026-09-24 on
/// the pinned build), so cutting a slow quit short costs nothing: the
/// profile is deleted either way.
const QUIT_GRACE: Duration = Duration::from_millis(500);

/// A self-contained document the worker can create once and reuse.
///
/// `html` is a thunk rather than a string because building it means
/// base64-encoding a megabyte of fonts and a megabyte of script, and a page
/// that is never used should never pay for that.
pub struct PageSpec {
    /// Identity. Two specs with the same key are the same page.
    pub key: &'static str,
    pub html: fn() -> String,
}

#[derive(Debug)]
pub enum HeadlessError {
    /// No browser to run this on, and why.
    Unavailable(ChromiumStatus),
    /// A browser was resolved but would not start.
    ///
    /// Separate from `Failed` because callers genuinely need to tell these
    /// apart and could not: a chart test spent four commits red on GitHub's
    /// Linux runners, where a Chromium resolves and then dies inside its own
    /// startup, and the only way to recognise that was to read the message
    /// text. "The environment has no working browser" and "your JavaScript
    /// threw" call for opposite responses.
    Launch(String),
    /// A browser ran the work and the work failed — a JavaScript exception,
    /// an unexpected output shape.
    Failed(String),
    /// No answer inside [`JOB_TIMEOUT`]: the worker was still busy with
    /// earlier calls, or the browser stopped answering and was killed.
    /// Separate from `Failed` because nothing was wrong with the work, so
    /// the same call may succeed if retried.
    TimedOut(String),
}

impl std::fmt::Display for HeadlessError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(status) => write!(formatter, "{}", status.detail()),
            Self::Launch(detail) | Self::Failed(detail) | Self::TimedOut(detail) => {
                write!(formatter, "{detail}")
            }
        }
    }
}

impl std::error::Error for HeadlessError {}

/// Evaluate a JavaScript expression in `page` and deserialize the result.
///
/// The expression is awaited (`awaitPromise`) and returned by value, so a
/// caller gets JSON rather than a remote object handle. This is the whole
/// public surface a consumer needs today; `print_to_pdf` will sit beside it
/// as a second [`Command`] variant.
pub fn evaluate_json(page: &'static PageSpec, expression: String) -> Result<Value, HeadlessError> {
    let page = ResolvedPage {
        key: page.key.to_string(),
        html: (page.html)(),
    };
    match run(page, Command::EvaluateJson(expression))? {
        JobOutput::Json(value) => Ok(value),
        JobOutput::Pdf(_) => Err(HeadlessError::Failed(
            "the headless worker returned PDF bytes for an evaluation".to_string(),
        )),
    }
}

/// Render a self-contained HTML document to PDF bytes.
///
/// The second consumer this module was built for (module docs above, and
/// the HTML->PDF export spec). `html` must be self-contained: every font and
/// image inlined as a data URI. The print preflight refuses external image,
/// stylesheet, font and script references (judged from the DOM, whether or
/// not they loaded) and missing/undecodable images or fonts instead of
/// silently dropping artwork. Nothing is written to disk here — the caller
/// owns the destination and its versioning policy.
///
/// The print options are fixed rather than exposed. `prefer_css_page_size`
/// with `print_background` and `scale: 1` is the combination the spec pins;
/// passing paper size or margins alongside it makes Chromium rescale the
/// content into its own paper box, which is the single most common way this
/// pipeline silently produces a wrong-sized page.
///
/// Two prints of one document are not byte-identical: they differ in the
/// `/CreationDate` and `/ModDate` Chromium stamps, to the second, and were
/// otherwise identical on one machine, whether the page was reused or the
/// browser relaunched. `tests::print_to_pdf_repeatability_is_measured`
/// re-measures it; other machines and platforms are not measured.
pub fn print_to_pdf(html: String) -> Result<Vec<u8>, HeadlessError> {
    // Content-addressed so an identical reprint reuses the loaded page and a
    // changed document can never be served from the previous one.
    let mut hasher = Sha256::new();
    hasher.update(html.as_bytes());
    let key = format!("print:{:x}", hasher.finalize());
    match run(ResolvedPage { key, html }, Command::PrintToPdf)? {
        JobOutput::Pdf(bytes) => Ok(bytes),
        JobOutput::Json(_) => Err(HeadlessError::Failed(
            "the headless worker returned JSON for a print".to_string(),
        )),
    }
}

fn run(page: ResolvedPage, command: Command) -> Result<JobOutput, HeadlessError> {
    submit(worker()?, page, command, JOB_TIMEOUT)
}

/// Queue one job and wait for its answer, both inside ONE `timeout`.
///
/// Only the answer used to be bounded. On 2026-09-23 a Chromium stopped
/// answering mid-suite: the four callers already queued timed out after
/// 30 s, and the five behind them blocked in `send` on the full queue for
/// twenty minutes, until someone SIGKILLed the browser. A deadline on the
/// send is what makes "degrade, never block" true for the caller who
/// arrives last.
fn submit(
    worker: &Sender<Job>,
    page: ResolvedPage,
    command: Command,
    timeout: Duration,
) -> Result<JobOutput, HeadlessError> {
    let deadline = Instant::now() + timeout;
    let (reply, answer) = crossbeam_channel::bounded(1);
    let job = Job {
        page,
        command,
        reply,
        timeout,
        deadline,
    };
    match worker.send_deadline(job, deadline) {
        Ok(()) => {}
        Err(SendTimeoutError::Timeout(_)) => return Err(still_busy(timeout)),
        Err(SendTimeoutError::Disconnected(_)) => return Err(worker_stopped()),
    }
    match answer.recv_deadline(deadline) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(HeadlessError::TimedOut(format!(
            "the headless page did not answer within {timeout:?}"
        ))),
        Err(RecvTimeoutError::Disconnected) => Err(worker_stopped()),
    }
}

/// A call whose time ran out before the browser got to it.
fn still_busy(timeout: Duration) -> HeadlessError {
    HeadlessError::TimedOut(format!(
        "the headless browser was still busy with earlier work after {timeout:?}"
    ))
}

fn worker_stopped() -> HeadlessError {
    HeadlessError::Failed("the headless worker stopped".to_string())
}

/// The browser situation, without starting anything.
pub fn status() -> ChromiumStatus {
    chromium::resolve(false)
}

enum Command {
    EvaluateJson(String),
    /// Print the loaded page with the fixed options the HTML->PDF export
    /// spec pins. Deliberately parameterless: every knob it omits is one
    /// the spec forbids passing.
    PrintToPdf,
}

/// One page, resolved to bytes the worker can load.
///
/// Charts are a `&'static PageSpec` — one pinned page reused forever. A
/// printed document is different every time, so the worker holds an owned
/// key and body rather than a borrowed spec. The key is what session reuse
/// compares, so a document's key carries a hash of its own HTML: identical
/// input reuses the loaded page, different input reloads it. Getting that
/// wrong would print the previous document.
struct ResolvedPage {
    key: String,
    html: String,
}

/// What a job hands back. Evaluation returns JSON, printing returns bytes;
/// forcing PDF bytes through `Value` would base64 a multi-megabyte file
/// through serde for no reason.
enum JobOutput {
    Json(Value),
    Pdf(Vec<u8>),
}

struct Job {
    page: ResolvedPage,
    command: Command,
    reply: Sender<Result<JobOutput, HeadlessError>>,
    /// How long the worker may spend on this job once it starts, after
    /// which it gives up on the browser. The caller's own timeout, so a
    /// test can shrink both at once.
    timeout: Duration,
    /// When the caller stops waiting. A job still queued at this point is
    /// answered as timed out, unserved.
    deadline: Instant,
}

static WORKER: OnceLock<Sender<Job>> = OnceLock::new();

/// Browser processes this worker launched and has not yet closed.
///
/// The worker closes its browser after [`IDLE_SHUTDOWN`], and a clean drop
/// closes it sooner — but a process that simply exits skips both. `cargo
/// test` ends with `std::process::exit`, and so does the desktop app on quit,
/// and each such exit left a 300 MB headless Chromium and its helpers alive
/// with nothing to tell them their parent was gone. Measured 2026-09-06 on
/// one developer machine after a day of test runs: 372 orphaned Chromium
/// processes and 137 abandoned profiles, enough to starve the machine until
/// the chart tests themselves timed out. So every launch is recorded here
/// and an `atexit` hook ends whatever is still listed when the process goes.
static LIVE_BROWSERS: Mutex<Vec<(u32, std::path::PathBuf)>> = Mutex::new(Vec::new());
static EXIT_HOOK: Once = Once::new();

fn track_browser(pid: u32, profile: &std::path::Path) {
    if let Ok(mut live) = LIVE_BROWSERS.lock() {
        live.push((pid, profile.to_path_buf()));
    }
    EXIT_HOOK.call_once(|| {
        // SAFETY: registers a plain `extern "C" fn()` that captures nothing.
        unsafe {
            libc::atexit(end_live_browsers);
        }
    });
}

fn untrack_browser(pid: u32) {
    if let Ok(mut live) = LIVE_BROWSERS.lock() {
        live.retain(|(live_pid, _)| *live_pid != pid);
    }
}

extern "C" fn end_live_browsers() {
    // `try_lock`: an exit hook must never block on a lock some dying thread
    // still holds. If it is contended, the worker is mid-close anyway.
    let Ok(live) = LIVE_BROWSERS.try_lock() else {
        return;
    };
    for (pid, profile) in live.iter() {
        end_own_process(*pid);
        // The profile is a few MB of caches and a lock file per launch;
        // 137 of them had accumulated before this hook existed.
        let _ = std::fs::remove_dir_all(profile);
    }
}

/// What a sweep of earlier sessions found and did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Browser processes ended because their owning GlassWork was gone.
    pub ended: usize,
    /// Profile directories removed.
    pub removed: usize,
    /// Of the browsers ended, those that ignored SIGTERM and were killed.
    pub killed: usize,
}

/// Reap sessions a previous process left behind.
///
/// The exit hook above covers a normal exit. It cannot cover a crash or a
/// force-kill — release builds abort on panic, and an abort runs no exit
/// hooks — so a crashed session still leaves a browser and a profile. Every
/// profile is named for the process that made it, and on Unix Chromium
/// records its own pid in the profile's `SingletonLock` symlink
/// (`<host>-<pid>`), which is enough to finish the job at the next start:
/// a profile whose owner is dead is swept, and the browser it names is
/// ended — SIGTERM, then SIGKILL after [`QUIT_GRACE`] — once
/// [`launched_with_profile`] confirms the pid still names that browser.
/// A profile whose owner is alive — another GlassWork, a test binary — is
/// left alone. Runs once per process, from app setup (on a thread of its
/// own, since a browser that ignores SIGTERM costs a grace period) and from
/// the worker's first use, whichever comes first.
pub fn sweep_orphaned_sessions() -> SweepReport {
    static SWEPT: OnceLock<SweepReport> = OnceLock::new();
    *SWEPT.get_or_init(|| sweep_orphaned_sessions_now(&std::env::temp_dir()))
}

fn sweep_orphaned_sessions_now(temp: &std::path::Path) -> SweepReport {
    let mut report = SweepReport::default();
    let Ok(entries) = std::fs::read_dir(temp) else {
        return report;
    };
    let stale: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(profile_owner)
                .is_some_and(|owner| owner != std::process::id() && !process_alive(owner))
        })
        .collect();
    let orphans: Vec<(u32, &std::path::Path)> = stale
        .iter()
        .filter_map(|profile| {
            let pid = chromium_pid_in(profile)?;
            launched_with_profile(pid, profile).then_some((pid, profile.as_path()))
        })
        .collect();
    // All at once, so the grace is paid once rather than per browser.
    for (pid, _) in &orphans {
        end_process(*pid);
    }
    report.ended = orphans.len();
    report.killed = kill_after_grace(&orphans);
    report.removed = stale
        .iter()
        .filter(|profile| std::fs::remove_dir_all(profile).is_ok())
        .count();
    if report != SweepReport::default() {
        tracing::info!(
            "Swept {} orphaned headless browser(s), {} of them killed after ignoring SIGTERM, \
             and {} profile(s) from earlier sessions",
            report.ended,
            report.killed,
            report.removed
        );
    }
    report
}

/// Give browsers that were sent SIGTERM up to [`QUIT_GRACE`] to go, then
/// SIGKILL each one that is still its profile's browser. Returns how many
/// were killed. Nothing to wait for returns at once.
fn kill_after_grace(browsers: &[(u32, &std::path::Path)]) -> usize {
    let still_running = || {
        browsers
            .iter()
            .filter(|(pid, profile)| launched_with_profile(*pid, profile))
    };
    let deadline = Instant::now() + QUIT_GRACE;
    while still_running().next().is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let survivors: Vec<u32> = still_running().map(|(pid, _)| *pid).collect();
    for pid in &survivors {
        kill_process(*pid);
    }
    survivors.len()
}

/// Whether `pid` is, right now, the browser launched with `profile`.
///
/// The pid in a dead owner's `SingletonLock` may by now name anything: a
/// profile can sit in temp for hours or days after its browser died, and
/// pids are reused. Signalling it unchecked would end whatever unrelated
/// process inherited the number. So the process's own arguments must carry
/// `--user-data-dir=<profile>`, exactly as [`open_session`] passed it — the
/// arguments rather than the executable, because "is this a Chromium"
/// would also pass the user's own browser. A process whose arguments cannot
/// be read — gone, a zombie, another user's — is not one to signal.
fn launched_with_profile(pid: u32, profile: &std::path::Path) -> bool {
    process_args(pid).is_some_and(|args| names_profile(&args, profile))
}

/// Whether `args` hold `--user-data-dir=<profile>` as one whole argument.
///
/// Arguments arrive NUL-separated, except that Chromium on Linux rewrites
/// its process title into one space-joined string, so either byte ends an
/// argument. Whole matters: `glasswork-headless-42` is a prefix of
/// `glasswork-headless-421`, another owner's profile.
fn names_profile(args: &[u8], profile: &std::path::Path) -> bool {
    let wanted = format!("--user-data-dir={}", profile.display());
    let wanted = wanted.as_bytes();
    let separates = |byte: Option<&u8>| matches!(byte, None | Some(0 | b' '));
    args.windows(wanted.len())
        .enumerate()
        .any(|(start, window)| {
            window == wanted
                && separates(start.checked_sub(1).and_then(|before| args.get(before)))
                && separates(args.get(start + wanted.len()))
        })
}

/// A process's arguments as the kernel reports them.
#[cfg(target_os = "linux")]
fn process_args(pid: u32) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/cmdline")).ok()
}

/// A process's arguments as the kernel reports them. After a 4-byte `argc`,
/// `KERN_PROCARGS2` holds the executable path and the arguments, all
/// NUL-separated. It appends the environment only for the calling process
/// itself — not for another one, even of the same user (measured
/// 2026-09-24, macOS 15) — so no environment variable passes for an argument.
#[cfg(target_os = "macos")]
fn process_args(pid: u32) -> Option<Vec<u8>> {
    let mut argmax: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    // SAFETY: `argmax` is `size` bytes and outlives the call.
    let status = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            std::ptr::from_mut(&mut argmax).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    let mut buffer = vec![0_u8; usize::try_from(argmax).ok()?];
    let mut size = buffer.len();
    let mut mib = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        libc::c_int::try_from(pid).ok()?,
    ];
    // SAFETY: `buffer` is `size` bytes and outlives the call.
    let status = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    Some(
        buffer
            .get(std::mem::size_of::<libc::c_int>()..size)?
            .to_vec(),
    )
}

/// Elsewhere nothing can be verified, so the sweep signals nothing. On
/// Windows the lock carries no pid anyway.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_args(_pid: u32) -> Option<Vec<u8>> {
    None
}

const PROFILE_PREFIX: &str = if crate::identity::DEVELOPMENT {
    "glasswork-dev-headless-"
} else {
    "glasswork-headless-"
};

/// A profile directory of its own for one browser launch,
/// `glasswork-headless-<pid>-<launch>`: named for this process so the sweep
/// can tell whose it is, and numbered so two browsers alive at once — two
/// workers in one process — never share one.
fn launch_profile() -> std::path::PathBuf {
    static LAUNCHES: AtomicU32 = AtomicU32::new(0);
    let launch = LAUNCHES.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{PROFILE_PREFIX}{}-{launch}", std::process::id()))
}

/// The process that made a profile, read off its directory name — the
/// `<pid>` in `glasswork-headless-<pid>-<launch>`, or in the bare
/// `glasswork-headless-<pid>` that builds before 2026-09-29 made.
fn profile_owner(name: &str) -> Option<u32> {
    name.strip_prefix(PROFILE_PREFIX)?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// The pid Chromium wrote into a profile's `SingletonLock` (Unix only; on
/// Windows the lock carries no pid, so only the directory is swept).
fn chromium_pid_in(profile: &std::path::Path) -> Option<u32> {
    let target = std::fs::read_link(profile.join("SingletonLock")).ok()?;
    target.to_str()?.rsplit('-').next()?.parse().ok()
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 delivers nothing; it only asks whether `pid` exists.
    // EPERM means it exists and belongs to someone else — still alive.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a query-only handle, closed immediately.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        CloseHandle(handle);
        true
    }
}

#[cfg(unix)]
fn end_process(pid: u32) {
    // SAFETY: a signal to a process this worker spawned, or one the sweep
    // has confirmed is an orphan's browser. Chromium's browser process
    // tears its helpers down on SIGTERM.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

#[cfg(windows)]
fn end_process(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: a handle to a process this worker spawned, closed after use.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 0);
            CloseHandle(handle);
        }
    }
}

/// SIGKILL: the stop a process cannot ignore.
#[cfg(unix)]
fn kill_process(pid: u32) {
    // SAFETY: a signal to a pid the caller knows is its browser — an
    // unreaped child, or an orphan the sweep has just verified.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// `TerminateProcess` is already the hard stop.
#[cfg(windows)]
fn kill_process(pid: u32) {
    end_process(pid);
}

/// End a browser THIS process launched: SIGTERM, then SIGKILL if it is
/// still there after [`QUIT_GRACE`].
///
/// The Chromium that wedged the suite on 2026-09-23 ignored SIGTERM, and
/// this hook then deleted its profile — the one thing the next start's
/// sweep could have found it by — leaving an orphan nothing would ever end.
/// A listed pid needs no further check before the SIGKILL: it is a child of
/// this process that nothing has reaped, so it still names that browser.
/// The sweep's pid comes from a lock file whose writer is gone, so the
/// sweep checks [`launched_with_profile`] first.
#[cfg(unix)]
fn end_own_process(pid: u32) {
    end_process(pid);
    let deadline = Instant::now() + QUIT_GRACE;
    while Instant::now() < deadline {
        if exited(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    kill_process(pid);
}

/// `TerminateProcess` is already the hard stop.
#[cfg(windows)]
fn end_own_process(pid: u32) {
    end_process(pid);
}

/// Whether a child of this process has exited. An exited child is a zombie
/// that keeps answering `kill(pid, 0)` until it is reaped, so this reaps it;
/// for any other pid `waitpid` fails with ECHILD and changes nothing.
#[cfg(unix)]
fn exited(pid: u32) -> bool {
    let mut status = 0;
    // SAFETY: WNOHANG never blocks, and `status` outlives the call.
    let reaped = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) };
    reaped == pid as libc::pid_t || !process_alive(pid)
}

/// Start (or reuse) the worker thread.
///
/// Resolving Chromium happens HERE, before a thread is spawned, so a caller
/// with no browser gets its typed answer without a process, a runtime or a
/// thread being created.
fn worker() -> Result<&'static Sender<Job>, HeadlessError> {
    if let Some(sender) = WORKER.get() {
        return Ok(sender);
    }
    sweep_orphaned_sessions();
    let status = chromium::resolve(true);
    if status.executable().is_none() {
        return Err(HeadlessError::Unavailable(status));
    }
    let (sender, receiver) = job_queue();
    let started = WORKER.set(sender);
    if started.is_err() {
        // Another thread won the race; its sender is the live one.
        return WORKER
            .get()
            .ok_or_else(|| HeadlessError::Failed("the headless worker vanished".to_string()));
    }
    std::thread::Builder::new()
        .name("glasswork-headless".to_string())
        .spawn(move || run_worker(receiver))
        .map_err(|error| HeadlessError::Failed(format!("could not start the worker: {error}")))?;
    WORKER
        .get()
        .ok_or_else(|| HeadlessError::Failed("the headless worker vanished".to_string()))
}

/// Jobs that may wait behind the one being served.
const QUEUE_CAPACITY: usize = 4;

/// A bounded channel: if a caller is already rendering, the next one waits
/// its turn — until its own deadline and no longer — rather than queuing an
/// unbounded backlog of work whose callers have all timed out.
fn job_queue() -> (Sender<Job>, Receiver<Job>) {
    crossbeam_channel::bounded(QUEUE_CAPACITY)
}

fn run_worker(receiver: Receiver<Job>) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::warn!("headless worker could not build a runtime: {error}");
            // Drain rather than drop: a caller blocked on recv would
            // otherwise wait out the full timeout for no reason.
            while let Ok(job) = receiver.recv() {
                let _ = job.reply.send(Err(HeadlessError::Failed(format!(
                    "no async runtime for the headless worker: {error}"
                ))));
            }
            return;
        }
    };

    let mut session: Option<Session> = None;
    loop {
        match receiver.recv_timeout(IDLE_SHUTDOWN) {
            Ok(job) => {
                // Its caller's time ran out while it queued. Answer rather
                // than drop it: a dropped reply reads as "the worker stopped"
                // to a caller that has not yet seen its own deadline pass —
                // on a loaded machine, one descheduled past it.
                if Instant::now() >= job.deadline {
                    let _ = job.reply.send(Err(still_busy(job.timeout)));
                    continue;
                }
                // Bounded from THIS job's start, not by its caller's
                // deadline: a job that queued for 29 s would otherwise get
                // 1 s, too little for a cold launch, and each such job would
                // kill the browser the next one needed.
                let result = runtime.block_on(async {
                    tokio::time::timeout(job.timeout, serve(&mut session, &job))
                        .await
                        .unwrap_or_else(|_| {
                            Err(HeadlessError::TimedOut(format!(
                                "the headless browser did not finish within {:?}, so it was \
                                 stopped; the next call starts a fresh one",
                                job.timeout
                            )))
                        })
                });
                if result.is_err() {
                    // A failed or abandoned job may have left a dead or
                    // wedged browser behind; dropping the session kills it
                    // (see `BrowserProcess`) and the next call relaunches
                    // instead of failing forever against a corpse.
                    session = None;
                }
                let _ = job.reply.send(result);
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(open) = session.take() {
                    runtime.block_on(open.close());
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Some(open) = session.take() {
        runtime.block_on(open.close());
    }
}

/// One live browser and the single page currently loaded into it.
struct Session {
    page: chromiumoxide::Page,
    page_key: String,
    process: BrowserProcess,
}

impl Session {
    async fn close(self) {
        self.process.quit().await;
    }
}

/// A browser this worker launched.
///
/// However it goes — closed, failed, or abandoned mid-job when a timeout
/// drops the future holding it — dropping it kills the process, forgets its
/// pid and removes its profile. That used to happen only on a clean close,
/// so a launch that failed after starting Chromium left its pid listed for
/// the exit hook to signal long after the number might name something else.
struct BrowserProcess {
    browser: Browser,
    handler: tokio::task::JoinHandle<()>,
    profile: std::path::PathBuf,
    /// The browser's process id, for the exit hook.
    pid: Option<u32>,
}

impl BrowserProcess {
    /// Ask the browser to quit and give it [`QUIT_GRACE`] to do so. Both
    /// awaits used to be unbounded, and `wait` on a Chromium that ignores
    /// the request never returns; the drop that follows kills what is left.
    async fn quit(mut self) {
        let _ = tokio::time::timeout(QUIT_GRACE, async {
            let _ = self.browser.close().await;
            let _ = self.browser.wait().await;
        })
        .await;
    }
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        // SIGKILL (TerminateProcess on Windows), not SIGTERM: this is the
        // path for a browser that stopped answering, and that one ignored
        // SIGTERM. tokio sends nothing once `quit` has seen the process
        // exit, so a recycled pid is never signalled.
        if let Some(child) = self.browser.get_mut_child() {
            let _ = child.inner.start_kill();
        }
        if let Some(pid) = self.pid {
            untrack_browser(pid);
        }
        self.handler.abort();
        // The profile is a few MB of caches and a lock file; leaving one
        // behind per launch would accumulate silently in temp.
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

async fn serve(session: &mut Option<Session>, job: &Job) -> Result<JobOutput, HeadlessError> {
    if session
        .as_ref()
        .is_some_and(|open| open.page_key != job.page.key)
    {
        if let Some(open) = session.take() {
            open.close().await;
        }
    }
    if session.is_none() {
        *session = Some(open_session(&job.page).await?);
    }
    let open = session
        .as_ref()
        .expect("a session was just opened or already existed");
    match &job.command {
        Command::EvaluateJson(expression) => {
            evaluate(&open.page, expression).await.map(JobOutput::Json)
        }
        Command::PrintToPdf => print(&open.page).await.map(JobOutput::Pdf),
    }
}

/// Chromium flags this pipeline adds to chromiumoxide's defaults.
///
/// Bare keys, with no leading `--`: chromiumoxide prepends the dashes itself,
/// and until 2026-09-24 these read `"--disable-gpu"` and so reached Chromium
/// as `----disable-gpu`, which it ignores without a word. A `key=value` flag
/// stays one string instead of chromiumoxide's `(key, value)` form, because
/// that form merges values under a shared key: beside the default
/// `force-color-profile=srgb` it would launch with `srgb,srgb`.
pub(crate) const CHROMIUM_FLAGS: [&str; 9] = [
    // Determinism, not performance: GPU rasterization and the sandbox's
    // font-service indirection both make output depend on the host rather
    // than on the input.
    "disable-gpu",
    "disable-lcd-text",
    "force-color-profile=srgb",
    "font-render-hinting=none",
    "hide-scrollbars",
    "disable-dev-shm-usage",
    // Nothing in these pages is remote; anything that tried to be would be a
    // determinism bug worth failing on.
    "disable-background-networking",
    NO_NETWORK,
    "no-first-run",
];

/// Every host name and IP address resolves to "not found" in this browser,
/// so no page reaches any network. The pages are self-contained by
/// contract, and the print page is agent HTML with scripts on
/// (`create_pdf_from_html`): without this, its `<img>`, `fetch`, worker
/// and beacon requests reached a loopback service before the print
/// preflight refused anything, and a script-only page printed the
/// service's answer into a PDF the agent reads back (POL-02, measured
/// 2026-10-17 on the pinned build; all five arrived without the rule, none
/// with it: `print_tests::a_printed_page_never_reaches_the_network`).
/// `data:` and `blob:` URLs never resolve a host, so inline assets load.
/// chromiumoxide's DevTools socket is opened by this process, not the page.
pub(crate) const NO_NETWORK: &str = "host-resolver-rules=MAP * ~NOTFOUND";

fn browser_config(
    executable: impl AsRef<std::path::Path>,
    profile: &std::path::Path,
) -> Result<BrowserConfig, HeadlessError> {
    BrowserConfig::builder()
        .chrome_executable(executable)
        .user_data_dir(profile)
        .new_headless_mode()
        // A fixed device scale keeps the SVG the page produces independent
        // of whatever display the host happens to have.
        .viewport(chromiumoxide::handler::viewport::Viewport {
            width: 1600,
            height: 1200,
            device_scale_factor: Some(1.0),
            ..Default::default()
        })
        .args(CHROMIUM_FLAGS)
        .build()
        .map_err(HeadlessError::Failed)
}

async fn open_session(page_spec: &ResolvedPage) -> Result<Session, HeadlessError> {
    let status = chromium::resolve(true);
    let Some(executable) = status.executable() else {
        return Err(HeadlessError::Unavailable(status));
    };
    // A profile of our own, per launch. chromiumoxide otherwise defaults
    // every launch to one shared `chromiumoxide-runner` directory, and
    // Chromium refuses to start when it finds another instance's — or a
    // crashed instance's — `SingletonLock` there. A second GlassWork window
    // would break the first's charts.
    let profile = launch_profile();
    let config = browser_config(executable, &profile)?;

    let (mut browser, mut handler_stream) = Browser::launch(config)
        .await
        .map_err(|error| HeadlessError::Launch(format!("could not launch Chromium: {error}")))?;
    let pid = browser.get_mut_child().and_then(|child| child.inner.id());
    if let Some(pid) = pid {
        track_browser(pid, &profile);
    }
    let handler = tokio::spawn(async move { while handler_stream.next().await.is_some() {} });
    // From here, an early return or a timeout drops `process`, which kills
    // the browser and forgets it.
    let process = BrowserProcess {
        browser,
        handler,
        profile,
        pid,
    };

    let page = process
        .browser
        .new_page("about:blank")
        .await
        .map_err(|error| HeadlessError::Failed(format!("could not open a page: {error}")))?;
    page.set_content(page_spec.html.clone())
        .await
        .map_err(|error| HeadlessError::Failed(format!("could not load the page: {error}")))?;

    Ok(Session {
        page,
        page_key: page_spec.key.clone(),
        process,
    })
}

/// Print the loaded page.
///
/// Waits for `document.fonts.ready` first. `set_content` resolves when the
/// DOM is parsed, not when data-URI `@font-face` rules have decoded, and a
/// print issued in that gap typesets the whole document in the fallback
/// face — a wrong PDF that nothing downstream can detect, because the text
/// is all there and all selectable. The wait is the difference between the
/// font the author chose and the font the browser had handy. Images and CSS
/// image URLs must also decode inside a bounded wait; external assets fail
/// with their source instead of silently printing a blank image placeholder.
///
/// The print asks Chromium for an outline built from the headings and a
/// tagged PDF. Measured 2026-09-30 on the pinned build (147.0.7693.0): a
/// two-page document with h1-h3 headings printed with no outline by
/// default and with four entries at the right depths and pages when asked
/// (725 bytes more, the same text); it was tagged either way, and asking
/// keeps it so when that default moves.
async fn print(page: &chromiumoxide::Page) -> Result<Vec<u8>, HeadlessError> {
    let assets = evaluate(page, include_str!("print_assets.js")).await?;
    if assets.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(HeadlessError::Failed(
            assets
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("PDF asset validation failed")
                .to_string(),
        ));
    }
    let params = PrintToPdfParams {
        print_background: Some(true),
        prefer_css_page_size: Some(true),
        scale: Some(1.0),
        display_header_footer: Some(false),
        landscape: None,
        paper_width: None,
        paper_height: None,
        margin_top: None,
        margin_bottom: None,
        margin_left: None,
        margin_right: None,
        page_ranges: None,
        header_template: None,
        footer_template: None,
        generate_document_outline: Some(true),
        generate_tagged_pdf: Some(true),
        ..Default::default()
    };
    page.pdf(params)
        .await
        .map_err(|error| HeadlessError::Failed(format!("Page.printToPDF failed: {error}")))
}

async fn evaluate(page: &chromiumoxide::Page, expression: &str) -> Result<Value, HeadlessError> {
    let params = EvaluateParams::builder()
        .expression(expression)
        .await_promise(true)
        .return_by_value(true)
        .build()
        .map_err(HeadlessError::Failed)?;
    let result = page
        .evaluate_expression(params)
        .await
        .map_err(|error| HeadlessError::Failed(error.to_string()))?;
    result
        .into_value()
        .map_err(|error| HeadlessError::Failed(format!("the page returned no JSON value: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unavailable_browser_reads_as_a_typed_result_not_a_panic() {
        // The degrade contract in one assertion: callers pattern-match on
        // Unavailable and fall back, so it must carry the reason with it.
        let error = HeadlessError::Unavailable(ChromiumStatus::NotInstalled {
            revision: chromium::PINNED_REVISION,
            approx_mb: chromium::APPROX_DOWNLOAD_MB,
        });
        assert!(error.to_string().contains("not installed"));
        assert!(matches!(error, HeadlessError::Unavailable(_)));
    }

    #[test]
    fn the_job_timeout_is_shorter_than_any_agent_would_wait() {
        // A wedged browser must not hold a tool call open indefinitely.
        assert!(JOB_TIMEOUT <= Duration::from_secs(60));
        assert!(IDLE_SHUTDOWN >= JOB_TIMEOUT);
    }

    /// The flags as Chromium receives them, read off chromiumoxide's own
    /// launch path. It formats arguments only inside `BrowserConfig::launch`
    /// and exposes no other view of them, so the "browser" here is a script
    /// that records its argv and exits. What it records is exactly what
    /// Chromium would have been handed.
    #[cfg(unix)]
    #[test]
    fn every_flag_reaches_chromium_with_exactly_two_dashes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let recorded = dir.path().join("argv");
        let fake_chromium = dir.path().join("chromium");
        std::fs::write(
            &fake_chromium,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                recorded.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

        let config = browser_config(&fake_chromium, &dir.path().join("profile")).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let exit = runtime
            .block_on(async { config.launch()?.wait().await })
            .unwrap();
        assert!(exit.success(), "{exit}");

        let argv = std::fs::read_to_string(&recorded).unwrap();
        let argv: Vec<&str> = argv.lines().collect();
        // The three chromiumoxide's defaults do not also pass, so the only
        // way they reach Chromium is from here.
        for flag in [
            "--disable-gpu",
            "--disable-lcd-text",
            "--font-render-hinting=none",
        ] {
            assert!(argv.contains(&flag), "{flag} missing from {argv:?}");
        }
        for flag in CHROMIUM_FLAGS {
            let expected = format!("--{flag}");
            assert!(
                argv.contains(&expected.as_str()),
                "{expected} missing from {argv:?}"
            );
        }
        let malformed: Vec<&&str> = argv.iter().filter(|arg| arg.starts_with("---")).collect();
        assert!(
            malformed.is_empty(),
            "Chromium ignores these: {malformed:?}"
        );
    }

    /// The least time between the measured prints.
    const PRINTS_APART: Duration = Duration::from_millis(1_100);

    /// The PDF keys a reprint is expected to change, which the measurement
    /// normalizes before comparing again.
    const VOLATILE_KEYS: [&str; 3] = ["/CreationDate", "/ModDate", "/ID"];

    /// Each maximal run `[start, end)` of bytes that differ at the same
    /// offset, over the two files' common length.
    fn differing_runs(a: &[u8], b: &[u8]) -> Vec<(usize, usize)> {
        let mut runs = Vec::new();
        let mut start = None;
        for offset in 0..a.len().min(b.len()) {
            match (a[offset] != b[offset], start) {
                (true, None) => start = Some(offset),
                (false, Some(begun)) => {
                    runs.push((begun, offset));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(begun) = start {
            runs.push((begun, a.len().min(b.len())));
        }
        runs
    }

    /// The last `/Name` on `offset`'s line before it: the key whose value a
    /// differing run falls in, for the uncompressed dictionaries Chromium
    /// writes.
    fn key_before(bytes: &[u8], offset: usize) -> Option<String> {
        let line_start = bytes[..offset]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |newline| newline + 1);
        let line = &bytes[line_start..offset];
        let slash = line.iter().rposition(|byte| *byte == b'/')?;
        let name: Vec<u8> = line[slash + 1..]
            .iter()
            .copied()
            .take_while(u8::is_ascii_alphanumeric)
            .collect();
        (!name.is_empty()).then(|| format!("/{}", String::from_utf8_lossy(&name)))
    }

    /// Object numbers in the order the file writes them.
    fn object_order(bytes: &[u8]) -> Vec<u32> {
        regex::bytes::Regex::new(r"(?m)^(\d+) 0 obj")
            .unwrap()
            .captures_iter(bytes)
            .filter_map(|capture| std::str::from_utf8(&capture[1]).ok()?.parse().ok())
            .collect()
    }

    /// `bytes` with every [`VOLATILE_KEYS`] value emptied.
    fn without_volatile_values(bytes: &[u8]) -> Vec<u8> {
        let dates = regex::bytes::Regex::new(r"/(CreationDate|ModDate)\s*\([^)]*\)").unwrap();
        let ids = regex::bytes::Regex::new(r"/ID\s*\[[^\]]*\]").unwrap();
        let dated = dates.replace_all(bytes, &b"/$1 ()"[..]);
        ids.replace_all(&dated, &b"/ID []"[..]).into_owned()
    }

    /// How two prints of one document compare.
    fn compare_prints(a: &[u8], b: &[u8]) -> Value {
        let regions: Vec<Value> = differing_runs(a, b)
            .into_iter()
            .map(|(start, end)| {
                serde_json::json!({"start": start, "end": end, "key": key_before(a, start)})
            })
            .collect();
        let normalized_identical = without_volatile_values(a) == without_volatile_values(b);
        serde_json::json!({
            "bytes": [a.len(), b.len()],
            "byte_identical": a == b,
            "differing_regions": regions,
            "same_object_order": object_order(a) == object_order(b),
            "identical_after_normalizing_volatile_keys": normalized_identical,
        })
    }

    #[test]
    fn a_reprint_comparison_names_the_keys_it_differs_in() {
        let print = |seconds: &str, body: &str| {
            format!(
                "%PDF-1.4\n1 0 obj\n<</Producer (Skia/PDF m147)\n/CreationDate (D:202609301518{seconds}+00'00')\n\
                 /ModDate (D:202609301518{seconds}+00'00')>>\nendobj\n2 0 obj\n({body})\nendobj\n\
                 trailer\n<</Size 3\n/ID [<AB{seconds}> <AB{seconds}>]>>\n"
            )
            .into_bytes()
        };
        let dated = compare_prints(&print("05", "same"), &print("06", "same"));
        assert_eq!(dated["byte_identical"], false);
        let keys: Vec<&Value> = dated["differing_regions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|region| &region["key"])
            .collect();
        assert_eq!(keys, ["/CreationDate", "/ModDate", "/ID", "/ID"]);
        assert_eq!(dated["identical_after_normalizing_volatile_keys"], true);
        assert_eq!(dated["same_object_order"], true);

        let body = compare_prints(&print("05", "same"), &print("05", "sane"));
        assert_eq!(body["differing_regions"][0]["key"], Value::Null);
        assert_eq!(body["identical_after_normalizing_volatile_keys"], false);

        let reordered = b"%PDF-1.4\n2 0 obj\n()\nendobj\n1 0 obj\n()\nendobj\n";
        let ordered = b"%PDF-1.4\n1 0 obj\n()\nendobj\n2 0 obj\n()\nendobj\n";
        assert_eq!(
            compare_prints(ordered, reordered)["same_object_order"],
            false
        );
        assert_eq!(
            compare_prints(&print("05", "same"), &print("05", "same"))["byte_identical"],
            true
        );
    }

    /// A measurement, not a gate: prints one representative document (the
    /// bundled fonts, a heading outline, a table, a link and an image)
    /// three times, at least [`PRINTS_APART`] apart, and writes a JSON
    /// record of how the prints compare to stderr. The
    /// second print reuses the loaded page; printing another document in
    /// between closes the browser, so the third comes from a new launch.
    /// Runs only when the pinned Chromium is already on disk
    /// (`chromium::resolve(false)`, which never downloads); otherwise the
    /// record says NOT RUN and claims nothing either way.
    #[test]
    #[ignore = "measurement: prints through the cached pinned Chromium; --nocapture shows its record"]
    fn print_to_pdf_repeatability_is_measured() {
        let status = chromium::resolve(false);
        let mut record = serde_json::json!({
            "what": "whether two prints of one HTML document through headless::print_to_pdf are byte-identical on one machine",
            "test": "cargo test --lib headless::tests::print_to_pdf_repeatability_is_measured -- --ignored --nocapture",
            "measured_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "machine": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH},
            "chromium_revision": chromium::PINNED_REVISION,
            "chromium": status.detail(),
        });
        if status.executable().is_none() {
            eprintln!("NOT RUN: chromium not cached: {}", status.detail());
            record["status"] = serde_json::json!("NOT RUN: chromium not cached");
            record["claim"] = serde_json::json!("none: nothing was printed");
            eprintln!("{}", serde_json::to_string_pretty(&record).unwrap());
            return;
        }
        let png = {
            let mut bytes = Vec::new();
            image::RgbImage::from_fn(64, 32, |x, y| image::Rgb([x as u8 * 4, y as u8 * 8, 128]))
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            bytes
        };
        use base64::Engine as _;
        let html = crate::agent::pdf_tools::with_embedded_fonts(&format!(
            "<!doctype html><html><head><title>Repeatability</title><style>@page{{size:Letter;margin:1in}}\
             body{{font-family:Inter}} code{{font-family:'JetBrains Mono'}}</style></head><body>\
             <h1>Quarterly letter</h1><p>Returns were <b>+4.2%</b> against <code>SPX</code>; see \
             <a href='https://example.com/letter'>the letter</a>.</p><img src='data:image/png;base64,{}' width=128>\
             <h2 style='break-before:page'>Holdings</h2><table border=1><tr><th>Symbol</th><th>Weight</th></tr>\
             <tr><td>FSRNQ</td><td>12.5%</td></tr></table></body></html>",
            base64::engine::general_purpose::STANDARD.encode(png)
        ));
        // Apart by more than a second, so a timestamp kept to the second
        // cannot match by luck: two prints inside one second were measured
        // byte-identical, which says nothing about a later reprint.
        let print = |html: &str| {
            std::thread::sleep(PRINTS_APART);
            print_to_pdf(html.to_string()).expect("print through the cached Chromium")
        };
        let first = print(&html);
        let reused = print(&html);
        print("<!doctype html><p>Another document, to close the browser.</p>");
        let relaunched = print(&html);
        let mut hasher = Sha256::new();
        hasher.update(html.as_bytes());
        record["status"] = serde_json::json!("measured");
        record["prints_apart_ms"] = serde_json::json!(PRINTS_APART.as_millis());
        record["document_sha256"] = serde_json::json!(format!("{:x}", hasher.finalize()));
        record["normalized_keys"] = serde_json::json!(VOLATILE_KEYS);
        record["same_page"] = compare_prints(&first, &reused);
        record["relaunched_browser"] = compare_prints(&first, &relaunched);
        let finding = |pair: &Value| {
            if pair["byte_identical"] == true {
                "byte-identical".to_string()
            } else if pair["identical_after_normalizing_volatile_keys"] == true {
                let mut keys: Vec<String> = pair["differing_regions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|region| region["key"].as_str().map(str::to_string))
                    .collect();
                keys.dedup();
                format!("differ only in {}", keys.join(", "))
            } else {
                "differ outside the volatile keys".to_string()
            }
        };
        record["claim"] = serde_json::json!(format!(
            "same page: {}; relaunched browser: {}; this machine and this Chromium only",
            finding(&record["same_page"]),
            finding(&record["relaunched_browser"])
        ));
        eprintln!("{}", serde_json::to_string_pretty(&record).unwrap());
    }
}

#[cfg(test)]
mod exit_hook_tests {
    use super::*;

    /// The hook itself only fires at process exit, which no in-process test
    /// can observe; what can be pinned is that a launch is listed until its
    /// close, so the hook has the right pids when it runs. The measurement
    /// that matters is external: the orphan count after a `cargo test`.
    #[test]
    fn a_launch_is_listed_until_it_is_closed() {
        let profile = std::env::temp_dir().join("glasswork-headless-test-hook");
        track_browser(4_000_000_001, &profile);
        track_browser(4_000_000_002, &profile);
        let listed = |pid: u32| LIVE_BROWSERS.lock().unwrap().iter().any(|(p, _)| *p == pid);
        assert!(listed(4_000_000_001));
        untrack_browser(4_000_000_001);
        assert!(!listed(4_000_000_001));
        assert!(listed(4_000_000_002));
        untrack_browser(4_000_000_002);
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// pid_max is far below this on every supported platform, so no process
    /// owns it: a profile named for it has a dead owner.
    const DEAD_OWNER: u32 = 4_000_000_123;

    /// A temp dir of its own per test, so parallel sweeps never see — or
    /// reap — each other's profiles, or a real one.
    fn orphaned_profile(temp: &Path, owner: u32) -> PathBuf {
        let profile = temp.join(format!("{PROFILE_PREFIX}{owner}"));
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("marker"), b"stale").unwrap();
        profile
    }

    /// A profile whose owner is dead is swept; one whose owner is alive —
    /// this very process — is not. No browser needed: the SingletonLock is
    /// simply absent, so nothing is ended and only the directory goes.
    #[test]
    fn a_dead_owners_profile_is_swept_and_a_live_owners_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let dead = orphaned_profile(temp.path(), DEAD_OWNER);
        let live = orphaned_profile(temp.path(), std::process::id());
        let report = sweep_orphaned_sessions_now(temp.path());
        assert!(!dead.exists(), "the dead owner's profile must be removed");
        assert!(live.exists(), "our own profile must be left alone");
        assert_eq!(report.removed, 1, "{report:?}");
        assert_eq!(report.ended, 0, "{report:?}");
        assert!(!process_alive(DEAD_OWNER));
        assert!(process_alive(std::process::id()));
    }

    /// The same, in the name [`launch_profile`] makes: the sweep reads this
    /// process out of it, and no two launches — two browsers alive at once —
    /// share one.
    #[test]
    fn the_sweep_reads_the_owner_of_a_launch_profile() {
        let (first, second) = (launch_profile(), launch_profile());
        assert_ne!(first, second, "two launches share a profile");
        let name = first.file_name().and_then(|name| name.to_str()).unwrap();
        assert_eq!(profile_owner(name), Some(std::process::id()), "{name}");

        let temp = tempfile::tempdir().unwrap();
        let live = temp.path().join(name);
        let dead = temp.path().join(format!("{PROFILE_PREFIX}{DEAD_OWNER}-0"));
        for profile in [&live, &dead] {
            std::fs::create_dir_all(profile).unwrap();
        }
        let report = sweep_orphaned_sessions_now(temp.path());
        assert!(live.exists(), "our own launch profile must be left alone");
        assert!(
            !dead.exists(),
            "a dead owner's launch profile must be removed"
        );
        assert_eq!(report.removed, 1, "{report:?}");
    }

    /// `/proc/<pid>/cmdline` and `KERN_PROCARGS2` hand back arguments
    /// NUL-separated — until Chromium on Linux rewrites its process title
    /// into one space-joined string. Either way the profile must be one
    /// whole argument: a profile whose name merely starts with this one's
    /// belongs to another owner's browser.
    #[test]
    fn the_profile_must_be_one_whole_argument() {
        let profile = Path::new("/tmp/glasswork-headless-42");
        let cases: [(&[u8], bool); 7] = [
            (b"chromium\0--headless=new\0--user-data-dir=/tmp/glasswork-headless-42\0--no-first-run\0", true),
            (b"chromium --headless=new --user-data-dir=/tmp/glasswork-headless-42 --no-first-run\0", true),
            (b"--user-data-dir=/tmp/glasswork-headless-42", true),
            (b"chromium\0--user-data-dir=/tmp/glasswork-headless-421\0", false),
            (b"chromium --user-data-dir=/tmp/glasswork-headless-42/Default\0", false),
            (b"chromium\0--flags=--user-data-dir=/tmp/glasswork-headless-42\0", false),
            (b"sleep\x0030\0", false),
        ];
        for (args, expected) in cases {
            assert_eq!(
                names_profile(args, profile),
                expected,
                "{:?}",
                String::from_utf8_lossy(args)
            );
        }
    }

    /// The pid in a dead owner's lock may by now name anything: a profile
    /// can sit in temp long after its browser died, and pids are reused.
    /// What it names must be verified as that profile's browser before it
    /// is signalled.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    mod identity {
        use super::*;
        use std::io::BufRead;
        use std::os::unix::process::ExitStatusExt;
        use std::process::{Child, Command, ExitStatus, Stdio};

        /// Point the profile's `SingletonLock` at `pid`, as Chromium does.
        fn lock_names(profile: &Path, pid: u32) {
            std::os::unix::fs::symlink(format!("test-host-{pid}"), profile.join("SingletonLock"))
                .unwrap();
        }

        /// A stand-in browser: `sh` with `args` in its argv, blocked in the
        /// `read` builtin. On SIGTERM it takes ~50 ms to quit, as a healthy
        /// Chromium does (~55 ms, measured 2026-09-24) — or, when told to,
        /// ignores it: the case the SIGKILL exists for. Returns once its
        /// trap is set.
        fn stand_in(args: &[String], ignore_sigterm: bool) -> Child {
            let script = if ignore_sigterm {
                "trap '' TERM; echo ready; read _"
            } else {
                "trap 'sleep 0.05; exit 0' TERM; echo ready; read _"
            };
            let mut child = Command::new("/bin/sh")
                .args(["-c", script, "sh"])
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn sh");
            let mut line = String::new();
            std::io::BufReader::new(child.stdout.take().expect("stdout"))
                .read_line(&mut line)
                .expect("read");
            assert_eq!(line.trim(), "ready");
            child
        }

        fn profile_arg(profile: &Path) -> String {
            format!("--user-data-dir={}", profile.display())
        }

        /// How `child` ended, or `None` if it is still running after
        /// `within` — in which case it is killed, so no test can hang.
        fn ending(child: &mut Child, within: Duration) -> Option<ExitStatus> {
            let deadline = Instant::now() + within;
            loop {
                if let Some(status) = child.try_wait().expect("try_wait") {
                    return Some(status);
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// The sharpest case: a lock naming the very process running the
        /// sweep. Signalling it would end this test binary.
        #[test]
        fn a_lock_naming_this_process_is_not_signalled() {
            let temp = tempfile::tempdir().unwrap();
            let profile = orphaned_profile(temp.path(), DEAD_OWNER);
            lock_names(&profile, std::process::id());
            let report = sweep_orphaned_sessions_now(temp.path());
            assert_eq!(report.ended, 0, "{report:?}");
            assert!(!profile.exists(), "the stale profile is still swept");
        }

        /// A lock naming a live process that is not this profile's browser:
        /// one that is not a Chromium at all, and one that is a browser for a
        /// different profile whose name starts with this one's.
        #[test]
        fn a_lock_naming_another_process_is_not_signalled() {
            let temp = tempfile::tempdir().unwrap();
            let profile = orphaned_profile(temp.path(), DEAD_OWNER);
            let neighbour = orphaned_profile(temp.path(), DEAD_OWNER + 1);
            let mut unrelated = stand_in(&[], false);
            let mut other_browser = stand_in(&[format!("{}0", profile_arg(&neighbour))], false);
            lock_names(&profile, unrelated.id());
            lock_names(&neighbour, other_browser.id());

            let report = sweep_orphaned_sessions_now(temp.path());

            assert_eq!(report.ended, 0, "{report:?}");
            assert_eq!(report.removed, 2, "{report:?}");
            for child in [&mut unrelated, &mut other_browser] {
                assert_eq!(
                    ending(child, Duration::from_millis(200)),
                    None,
                    "a process that is not the profile's browser was signalled"
                );
            }
        }

        /// The common case quits on SIGTERM, in its own time, and the sweep
        /// moves on as soon as it has — not before (a browser killed mid-quit
        /// never gets to shut down cleanly) and not after the full grace. The
        /// stand-in is this test's child, so once dead it lingers as a
        /// zombie that `kill(pid, 0)` still calls alive; the sweep must not
        /// mistake it for a browser that ignored the signal.
        #[test]
        fn an_orphan_that_obeys_sigterm_is_ended_without_waiting_out_the_grace() {
            let temp = tempfile::tempdir().unwrap();
            let profile = orphaned_profile(temp.path(), DEAD_OWNER);
            let mut browser = stand_in(&[profile_arg(&profile)], false);
            lock_names(&profile, browser.id());

            let started = Instant::now();
            let report = sweep_orphaned_sessions_now(temp.path());

            assert!(started.elapsed() < QUIT_GRACE, "{:?}", started.elapsed());
            let status = ending(&mut browser, Duration::from_secs(2)).expect("still running");
            assert!(status.success(), "not left to quit on its own: {status:?}");
            assert_eq!(
                report,
                SweepReport {
                    ended: 1,
                    removed: 1,
                    killed: 0
                }
            );
            assert!(!profile.exists());
        }

        /// An orphan that ignores SIGTERM used to survive every sweep; after
        /// the grace it is now killed.
        #[test]
        fn an_orphan_that_ignores_sigterm_is_killed() {
            let temp = tempfile::tempdir().unwrap();
            let profile = orphaned_profile(temp.path(), DEAD_OWNER);
            let mut browser = stand_in(&[profile_arg(&profile)], true);
            lock_names(&profile, browser.id());

            let report = sweep_orphaned_sessions_now(temp.path());

            let status = ending(&mut browser, Duration::from_secs(2))
                .expect("an orphan that ignores SIGTERM survived the sweep");
            assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");
            assert_eq!(
                report,
                SweepReport {
                    ended: 1,
                    removed: 1,
                    killed: 1
                }
            );
            assert!(!profile.exists());
        }

        /// The premise, on the pinned browser when one is installed: Chromium
        /// writes its own pid into `SingletonLock` and carries the profile in
        /// its arguments in a form the sweep recognises. A skip without a
        /// browser, or where one will not start, that
        /// `GLASSWORK_REQUIRE_CHROMIUM` turns into a failure.
        #[test]
        fn a_real_orphaned_chromium_is_recognised_and_ended() {
            const TEST: &str = "a_real_orphaned_chromium_is_recognised_and_ended";
            let status = chromium::resolve(false);
            let Some(executable) = status.executable() else {
                crate::headless::test_support::skip_without_chromium(TEST, &status.detail());
                return;
            };
            let temp = tempfile::tempdir().unwrap();
            let profile = temp.path().join(format!("{PROFILE_PREFIX}{DEAD_OWNER}"));
            let mut browser = Command::new(executable)
                .arg("--headless=new")
                .arg(profile_arg(&profile))
                // As chromiumoxide launches it: never touch the login
                // keychain or the network from a test.
                .args([
                    "--use-mock-keychain",
                    "--password-store=basic",
                    "--disable-background-networking",
                    "--no-first-run",
                    "about:blank",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn chromium");
            // Generous: a loaded machine has taken over 15 s to start the
            // browser, and the loop leaves as soon as the lock appears.
            let deadline = Instant::now() + Duration::from_secs(60);
            let pid = loop {
                if let Some(pid) = chromium_pid_in(&profile) {
                    break pid;
                }
                if browser.try_wait().expect("try_wait").is_some() || Instant::now() >= deadline {
                    let _ = browser.kill();
                    let _ = browser.wait();
                    crate::headless::test_support::skip_without_chromium(
                        TEST,
                        "Chromium wrote no SingletonLock",
                    );
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(pid, browser.id(), "the lock names the browser process");
            assert!(launched_with_profile(pid, &profile), "not recognised");

            let report = sweep_orphaned_sessions_now(temp.path());

            assert_eq!(report.ended, 1, "{report:?}");
            assert!(
                ending(&mut browser, Duration::from_secs(5)).is_some(),
                "the orphaned Chromium survived the sweep"
            );
        }
    }
}

#[cfg(test)]
mod print_tests {
    use super::*;

    /// POL-02 for the print browser: agent HTML (`create_pdf_from_html`)
    /// loads in Chromium with scripts on, so the page itself must reach no
    /// network. An image, a script `fetch`, a worker's fetch and a beacon
    /// aimed at a loopback service, by IP and by name, never connect, and a
    /// page whose script only fetches still prints without the response.
    #[test]
    fn a_printed_page_never_reaches_the_network() {
        use std::io::Read as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let script_only = format!(
            "<p>Enough text to print a page.</p><p id=out>none</p><script>\
             for (const url of ['http://127.0.0.1:{port}/script-fetch', 'http://localhost:{port}/by-name']) \
               fetch(url).then(r => r.text()).then(t => document.getElementById('out').textContent = 'GOT:' + t).catch(() => {{}});\
             new Worker(URL.createObjectURL(new Blob([\"fetch('http://127.0.0.1:{port}/worker')\"])));\
             navigator.sendBeacon('http://127.0.0.1:{port}/beacon', 'x');\
             try {{ new WebSocket('ws://127.0.0.1:{port}/socket'); }} catch (_) {{}}\
             </script>"
        );
        let with_image = format!(
            "<p>Enough text to print a page.</p><img src='http://127.0.0.1:{port}/img.png'>"
        );
        let printed = match print_to_pdf(script_only) {
            Err(HeadlessError::Unavailable(status)) => {
                test_support::skip_without_chromium(
                    "a_printed_page_never_reaches_the_network",
                    &status.detail(),
                );
                return;
            }
            other => other,
        };
        let refused = print_to_pdf(with_image);
        // Time for anything the pages queued to arrive.
        std::thread::sleep(Duration::from_millis(1_500));
        let mut reached = Vec::new();
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut request = [0; 256];
            let read = stream.read(&mut request).unwrap_or(0);
            reached.push(
                String::from_utf8_lossy(&request[..read])
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
        assert!(reached.is_empty(), "the print browser reached: {reached:?}");
        assert!(printed.is_ok(), "{printed:?}");
        assert!(
            matches!(refused, Err(HeadlessError::Failed(ref error)) if error.contains("Unsupported image asset")),
            "{refused:?}"
        );
    }

    #[test]
    fn print_rejects_broken_images_and_print_only_css_assets() {
        for (html, expected) in [
            ("<p>Enough text to pass extraction</p><img src='file:///missing.png'>", "Unsupported image asset"),
            ("<style>@media print{body{background-image:url(http://localhost:9999/missing.png)}}</style><p>Text</p>", "Unsupported image asset"),
            ("<p>Text</p><img src='data:image/png;base64,YmFk'>", "failed to decode"),
            // Judged from the DOM: none of these loads, so a check of what
            // loaded passed them and printed in fallback fonts or blanks.
            ("<link rel=stylesheet href='http://localhost:9999/missing.css'><p>Text</p>", "External stylesheet"),
            ("<script src='http://localhost:9999/missing.js'></script><p>Text</p>", "Script src"),
            // SVG scripts load through href, not src.
            ("<svg><script href='http://localhost:9999/missing.js'></script></svg><p>Text</p>", "Script href"),
            ("<svg xmlns:xlink='http://www.w3.org/1999/xlink'><script xlink:href='http://localhost:9999/x.js'></script></svg><p>Text</p>", "Script href"),
            ("<style>@font-face{font-family:Remote;src:url(http://localhost:9999/x.woff2)}</style><p style='font-family:Remote'>Text</p>", "External font source"),
            ("<style>@font-face{font-family:Broken;src:url(data:font/woff2;base64,YmFk)}</style><p style='font-family:Broken'>Text</p>", "failed to load; inline a valid font"),
        ] {
            match print_to_pdf(html.into()) {
                Err(HeadlessError::Unavailable(status)) => {
                    test_support::skip_without_chromium(
                        "print_rejects_broken_images_and_print_only_css_assets",
                        &status.detail(),
                    );
                    return;
                }
                Err(HeadlessError::Failed(error)) => assert!(error.contains(expected), "{error}"),
                other => panic!("missing image was not refused: {other:?}"),
            }
        }
    }

    /// End to end through the pinned browser when one is installed; a clean
    /// skip otherwise. When it runs, it proves the second consumer this
    /// module was built for: real PDF bytes with a selectable text layer.
    #[test]
    fn print_to_pdf_produces_a_pdf_with_selectable_text() {
        let html = "<!doctype html><html><head><style>@page{size:Letter;margin:1in}\
                    body{font-family:system-ui}</style></head><body>\
                    <h1>Print gate</h1><p>The quick brown fox — £1.00 — café.</p>\
                    <table border=1><tr><th>Symbol</th><th>Qty</th></tr>\
                    <tr><td>FSRNQ</td><td>-213</td></tr></table></body></html>"
            .to_string();
        let bytes = match print_to_pdf(html) {
            Ok(bytes) => bytes,
            Err(HeadlessError::Unavailable(status)) => {
                test_support::skip_without_chromium(
                    "print_to_pdf_produces_a_pdf_with_selectable_text",
                    &status.detail(),
                );
                return;
            }
            Err(error) => panic!("print failed: {error}"),
        };
        assert!(
            bytes.starts_with(b"%PDF"),
            "not a PDF: {:?}",
            &bytes[..8.min(bytes.len())]
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("printed.pdf");
        std::fs::write(&path, &bytes).unwrap();
        match crate::glass_pdf::text_census(&path, &crate::glass_pdf::hooks_for(None)) {
            Ok(census) => {
                assert_eq!(census.pages, 1, "{census:?}");
                assert!(census.chars > 30, "no text layer: {census:?}");
            }
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Printed, but could not verify text without PDFium: {error}");
            }
            Err(error) => panic!("census failed: {error}"),
        }
    }

    /// The accept paths an agent's HTML report relies on: inline SVG that
    /// references its own definitions (`url(#id)`, `<use href="#id">`),
    /// data-URI images in SVG and CSS, and inline data fonts. A Chromium
    /// serialization change or a preflight regex edit that refused these
    /// would refuse every report with an inline chart.
    #[test]
    fn print_accepts_inline_svg_references_and_css_data_images() {
        use base64::Engine as _;
        let mut png = Vec::new();
        image::RgbImage::from_pixel(1, 1, image::Rgb([0, 128, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let png = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        );
        let html = format!(
            "<!doctype html><html><head><style>body{{font-family:Inter}}\
             .bg{{width:8px;height:8px;background-image:url({png})}}</style></head><body>\
             <p>Inline chart</p><svg width='120' height='60'><defs>\
             <linearGradient id='g'><stop offset='0' stop-color='red'/><stop offset='1' stop-color='blue'/></linearGradient>\
             <clipPath id='c'><rect width='100' height='50'/></clipPath>\
             <marker id='m' markerWidth='4' markerHeight='4' refX='2' refY='2'><circle cx='2' cy='2' r='2'/></marker>\
             <mask id='k'><rect width='120' height='60' fill='white'/></mask>\
             <symbol id='s'><circle r='5' cx='5' cy='5'/></symbol></defs>\
             <rect width='120' height='60' fill='url(#g)' clip-path='url(#c)' mask='url(#k)'/>\
             <line x1='0' y1='0' x2='50' y2='50' stroke='black' marker-end='url(#m)'/>\
             <use href='#s'/><image width='8' height='8' href='{png}'/></svg>\
             <div class='bg'></div><div style='width:8px;height:8px;background-image:url({png})'></div>\
             </body></html>"
        );
        match print_to_pdf(crate::agent::pdf_tools::with_embedded_fonts(&html)) {
            Ok(bytes) => assert!(bytes.starts_with(b"%PDF")),
            Err(HeadlessError::Unavailable(status)) => test_support::skip_without_chromium(
                "print_accepts_inline_svg_references_and_css_data_images",
                &status.detail(),
            ),
            Err(error) => panic!("an inline-SVG report was refused: {error}"),
        }
    }

    fn large_table_html() -> String {
        let row = format!("<tr>{}</tr>", "<td>1,234.56</td>".repeat(8));
        format!(
            "<!doctype html><html><body><table>{}</table></body></html>",
            row.repeat(1500)
        )
    }

    /// The preflight must stay a small multiple of the cheapest walk over
    /// the same ~15k-element page, measured in the same browser run so the
    /// bound travels across machines (no wall-clock budget). Reading every
    /// computed longhand of every element and both pseudo-elements made it
    /// thousands of times that walk, enough to exhaust the job timeout on a
    /// large report table.
    #[test]
    fn print_preflight_cost_is_a_small_multiple_of_one_style_read_per_element() {
        static PAGE: PageSpec = PageSpec {
            key: "test:print-preflight-scaling",
            html: large_table_html,
        };
        let expression = format!(
            "(async () => {{\
               const nodes = document.querySelectorAll('*');\
               let start = performance.now();\
               for (const node of nodes) getComputedStyle(node).getPropertyValue('background-image');\
               const walk = performance.now() - start;\
               start = performance.now();\
               const result = await {};\
               return {{walk, preflight: performance.now() - start, nodes: nodes.length, result}};\
             }})()",
            include_str!("print_assets.js")
        );
        let measured = match evaluate_json(&PAGE, expression) {
            Ok(measured) => measured,
            Err(HeadlessError::Unavailable(status)) => {
                test_support::skip_without_chromium(
                    "print_preflight_cost_is_a_small_multiple_of_one_style_read_per_element",
                    &status.detail(),
                );
                return;
            }
            Err(error) => panic!("{error}"),
        };
        assert_eq!(measured["result"]["ok"], true, "{measured}");
        assert!(measured["nodes"].as_u64().unwrap() > 12_000, "{measured}");
        let walk = measured["walk"].as_f64().unwrap().max(1.0);
        let ratio = measured["preflight"].as_f64().unwrap() / walk;
        eprintln!("print preflight: {measured} ratio {ratio:.1}");
        assert!(
            ratio < 200.0,
            "preflight is {ratio:.0}x one style read per element: {measured}"
        );
    }

    /// The outline and tags [`print`] asks Chromium for, read back. A clean
    /// skip without a browser or without PDFium.
    #[test]
    fn print_to_pdf_outlines_the_headings_and_tags_the_pdf() {
        let html = "<!doctype html><html><head><style>@page{size:Letter;margin:1in}</style></head>\
                    <body><h1>Report</h1><p>Intro.</p><h2 style='break-before:page'>Detail</h2>\
                    <p>Body.</p></body></html>"
            .to_string();
        let bytes = match print_to_pdf(html) {
            Ok(bytes) => bytes,
            Err(HeadlessError::Unavailable(status)) => {
                test_support::skip_without_chromium(
                    "print_to_pdf_outlines_the_headings_and_tags_the_pdf",
                    &status.detail(),
                );
                return;
            }
            Err(error) => panic!("print failed: {error}"),
        };
        let Some(pdf) = crate::glass_pdf::pdfium_or_skip(
            crate::glass_pdf::PdfDocument::open(bytes),
            "the printed outline",
        ) else {
            return;
        };
        let outline = pdf.outline(16);
        let entries: Vec<(&str, usize, Option<usize>)> = outline
            .items
            .iter()
            .map(|item| (item.title.as_str(), item.depth, item.page_number))
            .collect();
        assert_eq!(entries, [("Report", 0, Some(1)), ("Detail", 1, Some(2))]);
        assert!(pdf.structure(1, 1).unwrap().tagged);
    }
}

#[cfg(test)]
mod wedge_tests {
    use super::*;

    /// The 2026-09-23 wedge without a browser: a worker that takes the first
    /// job and never answers it. Every caller must fail inside its own
    /// timeout — including the ones that arrive after the queue is full,
    /// which used to block on `send` until the browser was SIGKILLed.
    #[test]
    fn callers_behind_a_worker_that_never_answers_fail_within_their_timeout() {
        let (sender, receiver) = job_queue();
        // Holding the job keeps its reply channel open and holding the
        // receiver keeps the queue open: alive, and silent.
        std::thread::spawn(move || {
            let _held = receiver.recv();
            std::thread::sleep(Duration::from_secs(3600));
            drop(receiver);
        });
        let timeout = Duration::from_millis(200);
        let callers = QUEUE_CAPACITY + 4;
        let (done, finished) = std::sync::mpsc::channel();
        for _ in 0..callers {
            let sender = sender.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                let page = ResolvedPage {
                    key: "wedged".to_string(),
                    html: String::new(),
                };
                let _ = done.send(submit(&sender, page, Command::PrintToPdf, timeout));
            });
        }
        let bound = Instant::now() + Duration::from_secs(5);
        let mut outcomes = Vec::new();
        while outcomes.len() < callers {
            let left = bound.saturating_duration_since(Instant::now());
            match finished.recv_timeout(left) {
                Ok(outcome) => outcomes.push(outcome),
                Err(_) => panic!(
                    "{} of {callers} callers were still blocked 5s after a {timeout:?} timeout",
                    callers - outcomes.len()
                ),
            }
        }
        for outcome in outcomes {
            assert!(
                matches!(outcome, Err(HeadlessError::TimedOut(_))),
                "a caller the worker never answered must read as a timeout"
            );
        }
    }

    /// A job whose deadline passed while it queued is answered as timed
    /// out, not dropped. Dropping it closed the reply channel, and a caller
    /// descheduled past its own deadline saw the close first and reported
    /// "the headless worker stopped" — how the wedge test below failed on a
    /// loaded machine (2026-09-29).
    #[test]
    fn a_job_that_expires_in_the_queue_is_answered_as_a_timeout() {
        let (sender, receiver) = job_queue();
        let (reply, answer) = crossbeam_channel::bounded(1);
        sender
            .send(Job {
                page: ResolvedPage {
                    key: "expired".to_string(),
                    html: String::new(),
                },
                command: Command::PrintToPdf,
                reply,
                timeout: Duration::from_millis(200),
                deadline: Instant::now(),
            })
            .expect("queue");
        let worker = std::thread::spawn(move || run_worker(receiver));
        let answered = answer.recv_timeout(Duration::from_secs(5));
        drop(sender);
        worker.join().expect("worker");
        assert!(
            matches!(answered, Ok(Err(HeadlessError::TimedOut(_)))),
            "{:?}",
            answered
                .as_ref()
                .map(|result| result.as_ref().map(|_| "an answer"))
        );
    }

    static QUIET_PAGE: PageSpec = PageSpec {
        key: "headless-wedge-test",
        html: || "<!doctype html><html><body>wedge</body></html>".to_string(),
    };

    fn quiet_page() -> ResolvedPage {
        ResolvedPage {
            key: QUIET_PAGE.key.to_string(),
            html: (QUIET_PAGE.html)(),
        }
    }

    /// The worker's half, through a real browser: a page whose JavaScript
    /// never settles is stopped at the job's timeout, and the very next call
    /// is served by a relaunched browser rather than queued behind the
    /// corpse until chromiumoxide's own 30s request timeout.
    ///
    /// On a worker of its own. On the shared one, the hung job queued behind
    /// other tests' charts and prints and, in 10 of 12 loaded full-suite runs
    /// (measured 2026-09-29), expired there without reaching a page — so the
    /// test passed without exercising what it is named for.
    #[test]
    fn a_page_that_never_answers_is_stopped_and_the_next_call_is_served() {
        let status = status();
        if status.executable().is_none() {
            eprintln!("Skipping wedge test, no browser: {}", status.detail());
            return;
        }
        let (worker, receiver) = job_queue();
        let serving = std::thread::spawn(move || run_worker(receiver));
        let evaluate = |expression: &str, timeout| {
            submit(
                &worker,
                quiet_page(),
                Command::EvaluateJson(expression.to_string()),
                timeout,
            )
        };
        // Marks the first browser's page, so the last call can tell a
        // relaunched browser from this one.
        match evaluate("window.beforeTheHang = true", JOB_TIMEOUT) {
            Ok(JobOutput::Json(value)) => assert_eq!(value, true),
            Err(HeadlessError::Launch(detail)) => {
                eprintln!("Skipping wedge test, Chromium would not start: {detail}");
                return;
            }
            Err(error) => panic!("warm-up failed: {error}"),
            Ok(JobOutput::Pdf(_)) => panic!("warm-up returned PDF bytes"),
        }

        let started = Instant::now();
        // Held on `window`: V8 may collect a promise nothing references, and
        // CDP then answers "Promise was collected" instead of never answering.
        let hung = evaluate(
            "window.neverSettles = new Promise(() => {})",
            Duration::from_secs(2),
        );
        assert!(
            matches!(hung, Err(HeadlessError::TimedOut(_))),
            "a promise that never settles must time out, got {:?}",
            hung.as_ref().map(|_| "an answer")
        );
        assert!(started.elapsed() < Duration::from_secs(4));

        // The mark is gone only from a relaunched browser's page: the hung
        // job reached the page, and the worker dropped the browser it gave up
        // on. A job that expired in the queue leaves the marked page loaded,
        // as does a worker that keeps serving from the browser that hung.
        match evaluate(
            "window.beforeTheHang === undefined",
            Duration::from_secs(15),
        ) {
            Ok(JobOutput::Json(value)) => assert_eq!(
                value, true,
                "the next call was served by the browser that hung, not a relaunched one"
            ),
            Err(error) => panic!("the worker did not recover from the hung page: {error}"),
            Ok(JobOutput::Pdf(_)) => panic!("returned PDF bytes"),
        }
        drop(worker);
        serving.join().expect("worker");
    }

    /// The exit hook's hard stop, on a stand-in for the Chromium that
    /// ignored SIGTERM on 2026-09-23.
    #[cfg(unix)]
    #[test]
    fn a_browser_that_ignores_sigterm_is_killed_at_exit() {
        use std::io::BufRead;
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "trap '' TERM; echo ready; exec sleep 30"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn sh");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("read");
        assert_eq!(
            line.trim(),
            "ready",
            "SIGTERM must be ignored before it is sent"
        );
        end_own_process(child.id());
        let status = child.wait().expect("still ours to reap");
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");
    }

    /// And the common case does not wait out the grace: a process that
    /// obeys SIGTERM is reaped as soon as it exits, not mistaken for alive
    /// while it sits as a zombie.
    #[cfg(unix)]
    #[test]
    fn a_browser_that_obeys_sigterm_ends_without_waiting_out_the_grace() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let started = Instant::now();
        end_own_process(child.id());
        assert!(started.elapsed() < QUIT_GRACE, "{:?}", started.elapsed());
        let reaped = child.wait();
        assert!(
            reaped.is_err(),
            "already reaped, not left a zombie: {reaped:?}"
        );
    }
}
