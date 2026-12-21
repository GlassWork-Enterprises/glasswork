//! Local crash reports a user can attach to a GitHub issue.
//!
//! Nothing here sends anything anywhere. A report is a plain-text file in the
//! app log directory, with secrets redacted (`llm::redact`) and the home
//! directory written as `~`; the user decides whether to attach it.
//!
//! Three sources write one:
//! - the panic hook. Release builds set `panic = "abort"` (Cargo.toml), so a
//!   panic ends the app right after the hook runs, and the hook is the only
//!   code that ever sees it.
//! - the next launch, when the previous session's marker is still on disk and
//!   no panic report names that session: a native crash (PDFium, a segfault),
//!   an out-of-memory kill or a force quit, none of which runs Rust code on
//!   the way out.
//! - the frontend, for render errors and uncaught script errors.
//!
//! Layout under the app log directory (`PathResolver::app_log_dir`):
//!
//! ```text
//! glasswork.log, glasswork.log.1    size-capped log (LogFile)
//! session-running                   marker of the live session
//! crash-reports/<UTC>-<kind>.txt    the reports
//! ```

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

pub const REPORTS_DIR: &str = "crash-reports";
const LOG_FILE: &str = "glasswork.log";
const ROTATED_LOG_FILE: &str = "glasswork.log.1";
const SESSION_MARKER: &str = "session-running";
/// One log file's size before it rotates, so the pair stays under 4 MB.
const LOG_CAP_BYTES: u64 = 2 * 1024 * 1024;
/// How much of the log a report quotes.
const LOG_TAIL_BYTES: u64 = 32 * 1024;
/// The targets whose info lines the log file keeps, by prefix: GlassWork's
/// modules (`glasswork_lib::…`), Tauri, and every target a call site names
/// for itself (`target: "spreadsheet"`), which a report from a spreadsheet
/// session needs most. Other targets, dependencies among them, keep only
/// warnings and errors. Nothing below info: debug lines can quote what the
/// user is working on (a provider 400 logs previews of the last request
/// messages, `llm/openai_compat.rs`), and the file stays on disk and is
/// quoted in reports a user may attach in public. Stdout keeps the
/// `RUST_LOG` filter.
const LOG_FILE_INFO_TARGETS: &[&str] = &[
    "glasswork",
    "tauri",
    "agent",
    "anthropic",
    "atomic_file",
    "conversation",
    "simple_loop",
    "spreadsheet",
    "transcript",
    "workbench",
];
/// Reports of each kind kept on disk; older ones are pruned at launch and
/// after a frontend write. Per kind, so a run of interface errors cannot
/// push out the native crash a launch notice points at.
const MAX_REPORTS_PER_KIND: usize = 20;
/// Panic reports one session writes. Release builds abort on the first; a
/// debug build survives a panicking task, and a panic in a loop must not fill
/// the folder.
const MAX_PANIC_REPORTS_PER_SESSION: usize = 5;
/// Frontend fields are cut to this many characters before they are written.
const MAX_FRONTEND_FIELD_CHARS: usize = 16 * 1024;
/// Recorded in the session marker. A debug session that did not end cleanly
/// is not a crash to report: `tauri dev` kills the app on every rebuild, and
/// a debug build survives a panicking task. Dev builds share the installed
/// app's identifier, so its log folder and marker, which is why the WRITING
/// build's flag decides, not the reader's. Panic reports are written in every
/// build.
const DEBUG_BUILD: bool = cfg!(debug_assertions);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CrashReportKind {
    Panic,
    UncleanExit,
    Frontend,
}

impl CrashReportKind {
    const ALL: [Self; 3] = [Self::Panic, Self::UncleanExit, Self::Frontend];

    fn suffix(self) -> &'static str {
        match self {
            Self::Panic => "-panic.txt",
            Self::UncleanExit => "-unclean-exit.txt",
            Self::Frontend => "-frontend.txt",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Panic => "panic",
            Self::UncleanExit => "unclean exit",
            Self::Frontend => "frontend error",
        }
    }

    /// The kind a report file name carries, or `None` for anything that is
    /// not a report name: only `[A-Za-z0-9._-]`, no leading dot, a known
    /// suffix. IPC names pass through here, so no path can escape the folder.
    fn of_name(name: &str) -> Option<Self> {
        let plain = !name.starts_with('.')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        if !plain {
            return None;
        }
        Self::ALL
            .into_iter()
            .find(|kind| name.len() > kind.suffix().len() && name.ends_with(kind.suffix()))
    }
}

/// Where a frontend report came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FrontendErrorSource {
    /// A React render error the root error boundary caught.
    Render,
    /// A `window` `error` event: an uncaught exception.
    Error,
    /// A `window` `unhandledrejection` event.
    UnhandledRejection,
}

impl FrontendErrorSource {
    fn label(self) -> &'static str {
        match self {
            Self::Render => "render error",
            Self::Error => "uncaught error",
            Self::UnhandledRejection => "unhandled promise rejection",
        }
    }
}

/// What the frontend sends for one error.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontendCrashReport {
    pub source: FrontendErrorSource,
    pub message: String,
    pub stack: Option<String>,
    pub component_stack: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReportSummary {
    pub name: String,
    pub kind: CrashReportKind,
    pub modified_at_ms: i64,
    pub bytes: u64,
}

/// The live session, as its marker records it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionMarker {
    session: String,
    started: String,
    version: String,
    /// Written by a debug build ([`DEBUG_BUILD`]).
    debug: bool,
}

impl SessionMarker {
    fn encode(&self) -> String {
        format!(
            "session={}\nstarted={}\nversion={}\ndebug={}\n",
            self.session, self.started, self.version, self.debug
        )
    }

    fn decode(text: &str) -> Option<Self> {
        let field = |key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .map(str::to_string)
        };
        Some(Self {
            session: field("session").filter(|session| !session.is_empty())?,
            started: field("started").unwrap_or_default(),
            version: field("version").unwrap_or_default(),
            debug: field("debug").as_deref() == Some("true"),
        })
    }
}

/// The size-capped log file the tracing subscriber writes beside stdout.
///
/// It is created detached in `run()`, because the log directory is known only
/// once Tauri has its config, and attached by [`CrashReporter::start`]; lines
/// logged before that reach stdout only. Writes are unbuffered, so a line is
/// on disk before an abort can lose it. The panic hook never takes this lock:
/// it reads the file through its own handle.
#[derive(Clone, Default)]
pub struct LogFile(Arc<Mutex<Option<CappedLog>>>);

struct CappedLog {
    path: PathBuf,
    file: Option<File>,
    len: u64,
}

fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

impl CappedLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.len > 0 && self.len + bytes.len() as u64 > LOG_CAP_BYTES {
            // Closed first: Windows cannot rename a file this handle holds.
            self.file = None;
            let _ = fs::rename(&self.path, self.path.with_file_name(ROTATED_LOG_FILE));
            self.len = 0;
        }
        if self.file.is_none() {
            self.file = Some(open_append(&self.path)?);
        }
        if let Some(file) = self.file.as_mut() {
            file.write_all(bytes)?;
            self.len += bytes.len() as u64;
        }
        Ok(())
    }
}

/// What the log file keeps: [`LOG_FILE_INFO_TARGETS`] at info and above,
/// every other target at warn and above.
fn log_file_filter() -> tracing_subscriber::filter::Targets {
    tracing_subscriber::filter::Targets::new()
        .with_default(tracing::Level::WARN)
        .with_targets(
            LOG_FILE_INFO_TARGETS
                .iter()
                .map(|target| (*target, tracing::Level::INFO)),
        )
}

/// Stdout's filter when `RUST_LOG` is unset.
pub const DEFAULT_STDOUT_FILTER: &str = "glasswork=debug,tauri=info";

/// The target of the timing spans on the substrate commands
/// (`commands/glass_docx.rs`, `glass_docx_pdf.rs`, `glass_pdf.rs`,
/// `glass_slides.rs`, `artifact_modes.rs`) and of the spreadsheet apply's
/// stage line. Debug level, so only a developer who asks with
/// `RUST_LOG=latency=debug` sees them, and only on stdout: the log file keeps
/// nothing below info. A span records its command's name and time, never an
/// argument. `tests/contract_locks.rs` keeps every such command on it
/// (LATENCY LOCKS).
pub const LATENCY_TARGET: &str = "latency";

struct RedactingMakeWriter<W>(W);
struct RedactingWriter<W>(W);
impl<'a, W> tracing_subscriber::fmt::MakeWriter<'a> for RedactingMakeWriter<W>
where
    W: tracing_subscriber::fmt::MakeWriter<'a>,
{
    type Writer = RedactingWriter<W::Writer>;
    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter(self.0.make_writer())
    }
    fn make_writer_for(&'a self, metadata: &tracing::Metadata<'_>) -> Self::Writer {
        RedactingWriter(self.0.make_writer_for(metadata))
    }
}
impl<W: io::Write> io::Write for RedactingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = crate::llm::redact::redact_log_text(&String::from_utf8_lossy(bytes));
        self.0.write_all(text.as_bytes())?;
        Ok(bytes.len())
    }
    fn write_fmt(&mut self, args: std::fmt::Arguments<'_>) -> io::Result<()> {
        self.write_all(args.to_string().as_bytes())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The subscriber `run()` installs: `stdout` under `stdout_filter` (the
/// `RUST_LOG` directives), and the log file under its own filter, so a
/// target `RUST_LOG` leaves out still reaches the file a report quotes.
pub fn subscriber<W>(
    stdout_filter: &str,
    stdout: W,
    log: &LogFile,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::Layer;
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(RedactingMakeWriter(stdout))
                // A closing span prints its busy and idle time: under
                // `RUST_LOG=latency=debug`, one line per substrate command
                // (`LATENCY_TARGET`). No span reaches the log file.
                .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
                .with_filter(tracing_subscriber::EnvFilter::new(stdout_filter)),
        )
        .with(log.layer())
}

impl LogFile {
    /// The tracing layer that writes this file: plain text, filtered by
    /// [`log_file_filter`].
    pub fn layer<S>(&self) -> impl tracing_subscriber::Layer<S>
    where
        S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    {
        use tracing_subscriber::Layer;
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(self.clone())
            .with_filter(log_file_filter())
    }

    fn attach(&self, path: PathBuf) -> io::Result<()> {
        let file = open_append(&path)?;
        let len = file.metadata()?.len();
        *self.0.lock() = Some(CappedLog {
            path,
            file: Some(file),
            len,
        });
        Ok(())
    }
}

/// Every write is redacted (`llm::redact`) before it reaches disk: the file
/// is what reports quote, and it may hold a provider's error body or a
/// connector's URL. The tracing layer writes each event in one call;
/// `write_fmt` formats a whole `write!` first, so no secret is split across
/// two writes.
impl io::Write for &LogFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = crate::llm::redact::redact_log_text(&String::from_utf8_lossy(bytes));
        if let Some(log) = self.0.lock().as_mut() {
            log.write(text.as_bytes())?;
        }
        Ok(bytes.len())
    }

    fn write_fmt(&mut self, args: std::fmt::Arguments<'_>) -> io::Result<()> {
        self.write_all(args.to_string().as_bytes())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogFile {
    type Writer = &'a LogFile;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

/// The last `max` bytes of the log, older file first when the current one is
/// shorter than that, cut to whole lines.
fn log_tail(log_dir: &Path, max: u64) -> String {
    fn tail(path: &Path, max: u64) -> Vec<u8> {
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        let start = len.saturating_sub(max);
        let mut bytes = Vec::new();
        if file.seek(SeekFrom::Start(start)).is_ok() {
            let _ = file.take(max).read_to_end(&mut bytes);
        }
        if start > 0 {
            // The first line is cut; drop it.
            let cut = bytes.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
            bytes.drain(..cut);
        }
        bytes
    }
    let current = tail(&log_dir.join(LOG_FILE), max);
    let mut bytes = match max.checked_sub(current.len() as u64) {
        Some(left) if left > 0 => tail(&log_dir.join(ROTATED_LOG_FILE), left),
        _ => Vec::new(),
    };
    bytes.extend(current);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// What a report says in place of a backtrace whose frames name nothing.
const UNRESOLVED_BACKTRACE: &str =
    "(omitted: this build has no symbol names for its frames. The location above names the line \
     that panicked.)";

/// `backtrace` when its frames resolve, or [`UNRESOLVED_BACKTRACE`].
///
/// Release builds set `strip = true` (Cargo.toml), which leaves no symbol to
/// resolve a frame to: on macOS every frame reads `__mh_execute_header`, a
/// list that looks like data and is noise. A trace taken inside the panic
/// hook always passes through the hook's own closure in this module, so a
/// trace that never names this module resolved nothing.
fn readable_backtrace(backtrace: String) -> String {
    if backtrace.contains(module_path!()) {
        backtrace
    } else {
        UNRESOLVED_BACKTRACE.to_string()
    }
}

fn timestamp_now() -> (String, String) {
    let now = chrono::Utc::now();
    (
        now.format("%Y%m%dT%H%M%S%.3fZ").to_string(),
        now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    )
}

pub struct CrashReporter {
    log_dir: PathBuf,
    session_id: String,
    version: String,
    /// The home directory as text may spell it, longest first.
    home_spellings: Vec<String>,
    /// The report that explains the previous session's end, when it did not
    /// end cleanly.
    last_session_report: Option<String>,
    panic_reports: AtomicUsize,
}

impl CrashReporter {
    /// Open the log directory for a new session: account for how the last
    /// one ended, mark this one live, attach the log file and prune old
    /// reports. The panic hook is installed separately.
    pub fn start(
        log_dir: PathBuf,
        version: &str,
        home: Option<PathBuf>,
        log: &LogFile,
    ) -> io::Result<Arc<Self>> {
        Self::start_with(log_dir, version, home, log, DEBUG_BUILD)
    }

    /// [`Self::start`] for a build whose debug flag is `debug_build`.
    fn start_with(
        log_dir: PathBuf,
        version: &str,
        home: Option<PathBuf>,
        log: &LogFile,
        debug_build: bool,
    ) -> io::Result<Arc<Self>> {
        fs::create_dir_all(log_dir.join(REPORTS_DIR))?;
        let mut reporter = Self {
            log_dir,
            session_id: uuid::Uuid::new_v4().to_string(),
            version: version.to_string(),
            home_spellings: home_spellings(home.as_deref()),
            last_session_report: None,
            panic_reports: AtomicUsize::new(0),
        };
        // Before the log is attached, so the tail quoted is the last session's.
        if let Some(previous) = fs::read_to_string(reporter.marker_path())
            .ok()
            .and_then(|text| SessionMarker::decode(&text))
        {
            reporter.last_session_report = reporter.previous_session_report(&previous);
        }
        let (_, started) = timestamp_now();
        let marker = SessionMarker {
            session: reporter.session_id.clone(),
            started: started.clone(),
            version: reporter.version.clone(),
            debug: debug_build,
        };
        fs::write(reporter.marker_path(), marker.encode())?;
        log.attach(reporter.log_dir.join(LOG_FILE))?;
        let mut writer = log;
        let _ = writeln!(
            writer,
            "=== GlassWork {} session {} started {started} ===",
            reporter.version, reporter.session_id
        );
        reporter.prune();
        Ok(Arc::new(reporter))
    }

    /// Chain a hook that writes a panic report before the previous hook runs.
    ///
    /// Safe inside a panic: it takes no lock GlassWork holds (not the log
    /// file's, not tracing's), reads a bounded log tail, and stops writing
    /// after [`MAX_PANIC_REPORTS_PER_SESSION`].
    pub fn install_panic_hook(self: &Arc<Self>) {
        // Compile the redaction patterns now, so the hook never initializes a
        // `OnceLock` (re-entering one from a panic inside it would deadlock).
        let _ = crate::llm::redact::redact_log_text("");
        let reporter = self.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            reporter.record_panic(info);
            previous(info);
        }));
    }

    fn record_panic(&self, info: &std::panic::PanicHookInfo<'_>) {
        if self.panic_reports.fetch_add(1, Ordering::Relaxed) >= MAX_PANIC_REPORTS_PER_SESSION {
            return;
        }
        let thread = std::thread::current();
        let message = info.payload_as_str().unwrap_or("Box<dyn Any>");
        let location = info.location().map_or_else(
            || "unknown".to_string(),
            |at| format!("{}:{}:{}", at.file(), at.line(), at.column()),
        );
        let backtrace = readable_backtrace(std::backtrace::Backtrace::force_capture().to_string());
        let report = self.panic_report(
            thread.name().unwrap_or("<unnamed>"),
            message,
            &location,
            &backtrace,
        );
        let _ = self.write_report(CrashReportKind::Panic, &report);
    }

    fn panic_report(&self, thread: &str, message: &str, location: &str, backtrace: &str) -> String {
        format!(
            "{}Thread: {thread}\n\nMessage:\n{message}\n\nLocation: {location}\n\n\
             Backtrace:\n{backtrace}\n\n{}",
            self.header(CrashReportKind::Panic, &self.session_id, &self.version),
            self.log_section(),
        )
    }

    fn header(&self, kind: CrashReportKind, session: &str, version: &str) -> String {
        format!(
            "GlassWork crash report\nKind: {}\nVersion: {version}\nOS: {} {}\nSession: {session}\n\
             Time: {}\n",
            kind.label(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            timestamp_now().1,
        )
    }

    fn log_section(&self) -> String {
        format!(
            "Recent log ({LOG_FILE}, last {} KB):\n{}",
            LOG_TAIL_BYTES / 1024,
            log_tail(&self.log_dir, LOG_TAIL_BYTES)
        )
    }

    /// The report explaining how `previous` ended: its own panic report, or
    /// a new unclean-exit report. Nothing for a debug session (see
    /// [`DEBUG_BUILD`]).
    ///
    /// A marker left by another version is an update, not a crash: the
    /// Windows updater starts the installer and ends the app with
    /// `process::exit`, which skips `RunEvent::Exit`.
    fn previous_session_report(&self, previous: &SessionMarker) -> Option<String> {
        if previous.debug {
            return None;
        }
        if let Some(name) = self.panic_report_for(&previous.session) {
            return Some(name);
        }
        if previous.version != self.version {
            return None;
        }
        let native_log = if cfg!(target_os = "macos") {
            "macOS keeps its own log of a native crash, when there is one, in \
             ~/Library/Logs/DiagnosticReports, in a file whose name starts with GlassWork.\n\n"
        } else {
            ""
        };
        let report = format!(
            "{}Started: {}\n\nGlassWork did not shut down normally, and it recorded no panic. A \
             native crash (for example inside a document engine), the system ending GlassWork \
             for using too much memory, a force quit or a power loss all end a session this \
             way.\n\n{native_log}{}",
            self.header(
                CrashReportKind::UncleanExit,
                &previous.session,
                &previous.version
            ),
            previous.started,
            self.log_section(),
        );
        self.write_report(CrashReportKind::UncleanExit, &report)
            .ok()
    }

    /// The newest panic report naming `session`, read header-first.
    fn panic_report_for(&self, session: &str) -> Option<String> {
        let line = format!("\nSession: {session}\n");
        self.list().ok()?.into_iter().find_map(|report| {
            if report.kind != CrashReportKind::Panic {
                return None;
            }
            let mut head = Vec::new();
            File::open(self.reports_dir().join(&report.name))
                .ok()?
                .take(1024)
                .read_to_end(&mut head)
                .ok()?;
            String::from_utf8_lossy(&head)
                .contains(&line)
                .then_some(report.name)
        })
    }

    /// Write a frontend error report, returning its file name.
    pub fn record_frontend(&self, error: &FrontendCrashReport) -> io::Result<String> {
        // Redacted before the cut, so a cut cannot leave part of a secret
        // that no longer matches its value or shape.
        let field = |text: &str| -> String {
            self.sanitize(text)
                .chars()
                .take(MAX_FRONTEND_FIELD_CHARS)
                .collect()
        };
        let optional = |text: &Option<String>| {
            text.as_deref()
                .map(field)
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| "(none)".to_string())
        };
        let report = format!(
            "{}Source: {}\n\nMessage:\n{}\n\nStack:\n{}\n\nComponent stack:\n{}\n\n{}",
            self.header(CrashReportKind::Frontend, &self.session_id, &self.version),
            error.source.label(),
            field(&error.message),
            optional(&error.stack),
            optional(&error.component_stack),
            self.log_section(),
        );
        let name = self.write_report(CrashReportKind::Frontend, &report)?;
        self.prune();
        Ok(name)
    }

    /// Redact and write `report` as a new file, never replacing one.
    fn write_report(&self, kind: CrashReportKind, report: &str) -> io::Result<String> {
        let text = self.sanitize(report);
        let (stamp, _) = timestamp_now();
        let mut last_error = None;
        for attempt in 1..=5 {
            let name = if attempt == 1 {
                format!("{stamp}{}", kind.suffix())
            } else {
                format!("{stamp}-{attempt}{}", kind.suffix())
            };
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.reports_dir().join(&name))
            {
                Ok(mut file) => {
                    file.write_all(text.as_bytes())?;
                    return Ok(name);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| io::Error::other("no free report name")))
    }

    /// The home directory as `~`, then secrets redacted.
    fn sanitize(&self, text: &str) -> String {
        let mut text = text.to_string();
        for home in &self.home_spellings {
            text = text.replace(home.as_str(), "~");
        }
        crate::llm::redact::redact_log_text(&text)
    }

    /// The session ended cleanly: the next launch has nothing to report.
    pub fn end_session(&self) {
        let _ = fs::remove_file(self.marker_path());
    }

    /// Reports on disk, newest first.
    pub fn list(&self) -> io::Result<Vec<CrashReportSummary>> {
        let mut reports = Vec::new();
        for entry in fs::read_dir(self.reports_dir())? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(kind) = CrashReportKind::of_name(&name) else {
                continue;
            };
            let meta = entry.metadata()?;
            if !meta.is_file() {
                continue;
            }
            let modified_at_ms = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_millis() as i64);
            reports.push(CrashReportSummary {
                name,
                kind,
                modified_at_ms,
                bytes: meta.len(),
            });
        }
        // Names start with a UTC timestamp, so they sort by age.
        reports.sort_by(|a, b| b.name.cmp(&a.name));
        Ok(reports)
    }

    /// The path of report `name`, refusing anything that is not a report
    /// name or no longer exists.
    pub fn report_path(&self, name: &str) -> Result<PathBuf, String> {
        if CrashReportKind::of_name(name).is_none() {
            return Err(format!("'{name}' is not a crash report name."));
        }
        let path = self.reports_dir().join(name);
        if !path.is_file() {
            return Err(format!("Crash report {name} no longer exists."));
        }
        Ok(path)
    }

    pub fn read(&self, name: &str) -> Result<String, String> {
        let path = self.report_path(name)?;
        fs::read_to_string(&path).map_err(|error| format!("Could not read {name}: {error}"))
    }

    pub fn delete(&self, name: &str) -> Result<(), String> {
        let path = self.report_path(name)?;
        fs::remove_file(&path).map_err(|error| format!("Could not delete {name}: {error}"))
    }

    /// The report explaining the previous session's end, while it exists.
    pub fn last_session_report(&self) -> Option<&str> {
        self.last_session_report.as_deref()
    }

    pub fn reports_dir(&self) -> PathBuf {
        self.log_dir.join(REPORTS_DIR)
    }

    /// The reports folder as a user may be shown it, home as `~`.
    pub fn display_reports_dir(&self) -> String {
        self.sanitize(&self.reports_dir().to_string_lossy())
    }

    fn marker_path(&self) -> PathBuf {
        self.log_dir.join(SESSION_MARKER)
    }

    fn prune(&self) {
        let Ok(reports) = self.list() else {
            return;
        };
        for kind in CrashReportKind::ALL {
            let older = reports
                .iter()
                .filter(|report| report.kind == kind)
                .skip(MAX_REPORTS_PER_KIND);
            for report in older {
                let _ = fs::remove_file(self.reports_dir().join(&report.name));
            }
        }
    }
}

/// Every spelling of `home` a report may contain: as is, JSON-escaped, and
/// with forward slashes on Windows. Longest first, so no spelling is left
/// half-replaced by a shorter one.
fn home_spellings(home: Option<&Path>) -> Vec<String> {
    let Some(home) = home.map(|home| home.to_string_lossy().into_owned()) else {
        return Vec::new();
    };
    let home = home.trim_end_matches(['/', '\\']).to_string();
    if home.len() < 2 {
        return Vec::new();
    }
    let mut spellings = vec![home.replace('\\', "\\\\"), home.replace('\\', "/"), home];
    spellings.sort_by_key(|spelling| std::cmp::Reverse(spelling.len()));
    spellings.dedup();
    spellings
}

#[cfg(test)]
impl CrashReporter {
    /// [`Self::start`] as a release build runs it, so a session that did not
    /// end cleanly is reported. A test build is a debug build, whose unclean
    /// exits are not (see [`DEBUG_BUILD`]).
    pub(crate) fn start_release_for_eval(
        log_dir: PathBuf,
        version: &str,
        home: Option<PathBuf>,
        log: &LogFile,
    ) -> io::Result<Arc<Self>> {
        Self::start_with(log_dir, version, home, log, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn start(dir: &Path, home: &str) -> Arc<CrashReporter> {
        CrashReporter::start(
            dir.to_path_buf(),
            "9.9.9",
            Some(PathBuf::from(home)),
            &LogFile::default(),
        )
        .expect("reporter starts")
    }

    fn only_report(reporter: &CrashReporter, kind: CrashReportKind) -> String {
        let reports: Vec<_> = reporter
            .list()
            .unwrap()
            .into_iter()
            .filter(|report| report.kind == kind)
            .collect();
        assert_eq!(reports.len(), 1, "{reports:?}");
        reporter.read(&reports[0].name).unwrap()
    }

    #[test]
    fn a_panic_report_names_the_session_and_hides_secrets_and_home() {
        let dir = tempfile::tempdir().unwrap();
        let reporter = start(dir.path(), "/Users/pat");
        let report = reporter.panic_report(
            "tokio-runtime-worker",
            &format!("called with api_key={SECRET} on /Users/pat/Desktop/q3.xlsx"),
            "/Users/pat/.cargo/registry/src/x.rs:12:5",
            "   0: glasswork_lib::run",
        );
        reporter
            .write_report(CrashReportKind::Panic, &report)
            .unwrap();

        let written = only_report(&reporter, CrashReportKind::Panic);
        assert!(written.starts_with("GlassWork crash report\nKind: panic\nVersion: 9.9.9\n"));
        assert!(written.contains(&format!("\nSession: {}\n", reporter.session_id)));
        assert!(written.contains("Thread: tokio-runtime-worker"));
        assert!(written.contains("~/Desktop/q3.xlsx"));
        assert!(written.contains("Location: ~/.cargo/registry/src/x.rs:12:5"));
        assert!(written.contains("api_key=[REDACTED]"));
        assert!(!written.contains(SECRET));
        assert!(!written.contains("/Users/pat"));
        assert!(written.contains("Backtrace:\n   0: glasswork_lib::run"));
    }

    /// The stripped trace is what a probe built with the release profile's
    /// settings (`strip = true`) printed on macOS: one symbol for every frame.
    #[test]
    fn a_stripped_backtrace_is_replaced_by_a_line_saying_so() {
        let stripped = "   0: __mh_execute_header\n   1: __mh_execute_header\n";
        assert_eq!(readable_backtrace(stripped.into()), UNRESOLVED_BACKTRACE);
        assert_eq!(readable_backtrace(String::new()), UNRESOLVED_BACKTRACE);
        let resolved = "   0: std::backtrace::Backtrace::create\n   1: \
             glasswork_lib::crash_report::CrashReporter::install_panic_hook::{{closure}}\n";
        assert_eq!(readable_backtrace(resolved.into()), resolved);
    }

    #[test]
    fn windows_homes_are_hidden_in_every_spelling() {
        let spellings = home_spellings(Some(Path::new(r"C:\Users\Pat\")));
        assert_eq!(
            spellings,
            vec![
                r"C:\\Users\\Pat".to_string(),
                "C:/Users/Pat".to_string(),
                r"C:\Users\Pat".to_string(),
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        let mut reporter = Arc::try_unwrap(start(dir.path(), "/unused")).ok().unwrap();
        reporter.home_spellings = spellings;
        assert_eq!(
            reporter.sanitize(r#"C:\Users\Pat\a.pdf, "C:\\Users\\Pat\\b.pdf", C:/Users/Pat/c.pdf"#),
            r#"~\a.pdf, "~\\b.pdf", ~/c.pdf"#
        );
        assert!(home_spellings(Some(Path::new("/"))).is_empty());
        assert!(home_spellings(None).is_empty());
    }

    #[test]
    fn a_report_quotes_the_log_tail_in_whole_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::default();
        let reporter = CrashReporter::start(dir.path().into(), "9.9.9", None, &log).unwrap();
        for line in 0..4000 {
            writeln!(&log, "line {line:05} api_key=hunter2hunter2").unwrap();
        }
        let tail = log_tail(dir.path(), 1024);
        assert!(tail.len() <= 1024);
        assert!(tail.starts_with("line "), "{tail:?}");
        // Redacted on its way to disk, and again in the report.
        assert!(
            tail.ends_with("line 03999 api_key=[REDACTED]\n"),
            "{tail:?}"
        );

        let report = reporter
            .record_frontend(&FrontendCrashReport {
                source: FrontendErrorSource::Render,
                message: "Cannot read properties of undefined".into(),
                stack: Some("at Grid (Grid.tsx:10)".into()),
                component_stack: None,
            })
            .unwrap();
        let text = reporter.read(&report).unwrap();
        assert!(text.contains("Kind: frontend error"));
        assert!(text.contains("Source: render error"));
        assert!(text.contains("Component stack:\n(none)"));
        assert!(text.contains("line 03999 api_key=[REDACTED]"));
        assert!(!text.contains("hunter2hunter2"));
    }

    /// Composed as `run()` composes it: stdout passes debug, the file keeps
    /// its own level.
    #[test]
    fn the_log_file_keeps_info_and_above_only() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::default();
        log.attach(dir.path().join(LOG_FILE)).unwrap();
        log_through_run_subscriber(&log, || {
            tracing::debug!("role=user content=\"Q3 revenue by region\"");
            tracing::info!("opened workbook");
            tracing::warn!("provider refused the request");
        });
        let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        assert!(text.contains("opened workbook"), "{text}");
        assert!(text.contains("provider refused the request"), "{text}");
        assert!(!text.contains("Q3 revenue"), "{text}");
        assert!(!text.contains('\u{1b}'), "no ANSI colour codes: {text:?}");
    }

    /// Through the subscriber `run()` installs, with the default `RUST_LOG`
    /// and stdout discarded.
    fn log_through_run_subscriber(log: &LogFile, events: impl FnOnce()) {
        let subscriber = subscriber(DEFAULT_STDOUT_FILTER, io::sink, log);
        tracing::subscriber::with_default(subscriber, events);
    }

    /// Call sites that name their own target (`spreadsheet`, `simple_loop`,
    /// `agent::…`) are the context a report from a spreadsheet session
    /// needs. Their info and above reach the file; debug still does not.
    #[test]
    fn the_log_file_keeps_lines_from_custom_targets() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::default();
        log.attach(dir.path().join(LOG_FILE)).unwrap();
        log_through_run_subscriber(&log, || {
            tracing::warn!(target: "spreadsheet", "warm-up failed for the import");
            tracing::error!(target: "transcript", "transcript append failed");
            tracing::info!(target: "simple_loop", "run finished");
            tracing::warn!(target: "agent::compactor", "compaction skipped");
            // `event!`, so the TARGET LOCK below does not read these as
            // GlassWork's own targets.
            tracing::event!(target: "some_dependency", tracing::Level::WARN, "a dependency warning");
            tracing::event!(target: "some_dependency", tracing::Level::INFO, "a dependency notice");
            tracing::debug!(target: "spreadsheet", "cell A1 = \"Q3 revenue\"");
        });
        let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        for kept in [
            "warm-up failed for the import",
            "transcript append failed",
            "run finished",
            "compaction skipped",
            "a dependency warning",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
        assert!(!text.contains("a dependency notice"), "{text}");
        assert!(!text.contains("Q3 revenue"), "{text}");
    }

    /// A latency span prints its time on stdout when `RUST_LOG` asks for the
    /// target, prints nothing by default, and never reaches the log file,
    /// whose lines a crash report quotes.
    #[test]
    fn latency_spans_print_on_request_and_never_reach_the_log_file() {
        struct Captured(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl io::Write for Captured {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let asked = format!("{LATENCY_TARGET}=debug");
        for (filter, printed) in [(DEFAULT_STDOUT_FILTER, false), (asked.as_str(), true)] {
            let dir = tempfile::tempdir().unwrap();
            let log = LogFile::default();
            log.attach(dir.path().join(LOG_FILE)).unwrap();
            let stdout = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let writer = stdout.clone();
            let subscriber = subscriber(filter, move || Captured(writer.clone()), &log);
            tracing::subscriber::with_default(subscriber, || {
                tracing::debug_span!(target: LATENCY_TARGET, "glass_docx_open").in_scope(|| {
                    tracing::warn!("a warning inside the command");
                });
            });
            let stdout = String::from_utf8(stdout.lock().clone()).unwrap();
            assert_eq!(
                stdout.contains("glass_docx_open") && stdout.contains("time.busy"),
                printed,
                "{filter}: {stdout}"
            );
            let file = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
            assert!(file.contains("a warning inside the command"), "{file}");
            assert!(!file.contains("glass_docx_open"), "{file}");
        }
    }

    /// TARGET LOCK: every target a call site names for itself is in
    /// `LOG_FILE_INFO_TARGETS`, so a new `target: "…"` keeps its info lines
    /// in the file reports quote.
    #[test]
    fn every_named_target_keeps_its_info_lines_in_the_log_file() {
        let call_site =
            regex::Regex::new(r#"(?:info|warn|error)!\(\s*target:\s*"([^"]+)""#).unwrap();
        let filter = log_file_filter();
        let mut named = 0;
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = dirs.pop() {
            for path in fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
            {
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_none_or(|extension| extension != "rs") {
                    continue;
                }
                let text = fs::read_to_string(&path).unwrap();
                for target in call_site.captures_iter(&text) {
                    named += 1;
                    assert!(
                        filter.would_enable(&target[1], &tracing::Level::INFO),
                        "{} logs to target {:?}, which LOG_FILE_INFO_TARGETS leaves out",
                        path.display(),
                        &target[1]
                    );
                }
            }
        }
        assert!(
            named > 50,
            "only {named} named targets found: the pattern no longer matches"
        );
    }

    /// The file holds what a report quotes, so a secret is redacted before
    /// the line reaches disk: a key a provider echoes in its error body, and
    /// a connector URL's credentials and query token.
    #[test]
    fn secrets_are_redacted_before_a_line_reaches_the_log_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::default();
        log.attach(dir.path().join(LOG_FILE)).unwrap();
        // Assembled at run time so the secret scan does not read a fixture
        // as a committed key.
        let key = ["sk-proj-", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"].concat();
        log_through_run_subscriber(&log, || {
            tracing::warn!(
                "OpenAI API error (HTTP 401, attempt 1): {}",
                format!(
                    r#"{{"error":{{"message":"Incorrect API key provided: {key}.","type":"invalid_request_error"}}}}"#
                )
            );
            tracing::warn!(
                "Connector 'Notes' failed to connect: Connector unreachable: error sending \
                 request for url (https://pat:hunter2pass@mcp.example.test/mcp?token=abc123def456ghi)"
            );
        });
        let mut writer = &log;
        writeln!(writer, "api_key={key}").unwrap();
        let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        assert!(
            text.contains("Incorrect API key provided: [REDACTED]."),
            "{text}"
        );
        assert!(
            text.contains("mcp.example.test/mcp?token=[REDACTED]"),
            "{text}"
        );
        for secret in [key.as_str(), "hunter2pass", "abc123def456ghi"] {
            assert!(!text.contains(secret), "{secret} reached the file: {text}");
        }
    }

    #[test]
    fn the_log_rotates_at_its_cap_and_the_tail_spans_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::default();
        log.attach(dir.path().join(LOG_FILE)).unwrap();
        let line = format!("{}\n", "x".repeat(1023));
        for _ in 0..(LOG_CAP_BYTES / 1024) {
            (&log).write_all(line.as_bytes()).unwrap();
        }
        (&log).write_all(b"after rotation\n").unwrap();

        let current = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        assert_eq!(current, "after rotation\n");
        let rotated = fs::metadata(dir.path().join(ROTATED_LOG_FILE)).unwrap();
        assert_eq!(rotated.len(), LOG_CAP_BYTES);
        let tail = log_tail(dir.path(), 4096);
        assert!(tail.ends_with("x\nafter rotation\n"), "{tail:?}");
        assert!(tail.len() <= 4096);
    }

    #[test]
    fn a_clean_exit_leaves_nothing_to_report() {
        let dir = tempfile::tempdir().unwrap();
        let first = start(dir.path(), "/Users/pat");
        assert!(dir.path().join(SESSION_MARKER).is_file());
        first.end_session();
        assert!(!dir.path().join(SESSION_MARKER).exists());

        let second = start(dir.path(), "/Users/pat");
        assert_eq!(second.last_session_report(), None);
        assert!(second.list().unwrap().is_empty());
    }

    /// A session whose process died, as the next launch finds it: its marker
    /// still on disk, one log line written. `debug_build` is the build that
    /// ran it.
    fn crashed_session(dir: &Path, debug_build: bool) -> SessionMarker {
        let log = LogFile::default();
        let crashed = CrashReporter::start_with(
            dir.into(),
            "1.0.0",
            Some("/Users/pat".into()),
            &log,
            debug_build,
        )
        .unwrap();
        writeln!(&log, "opening /Users/pat/report.pdf").unwrap();
        drop(crashed); // no end_session
        SessionMarker::decode(&fs::read_to_string(dir.join(SESSION_MARKER)).unwrap()).unwrap()
    }

    #[test]
    fn an_unclean_exit_is_reported_with_the_last_sessions_log() {
        let dir = tempfile::tempdir().unwrap();
        let crashed = crashed_session(dir.path(), false);
        assert!(!crashed.debug);

        let next = CrashReporter::start_with(
            dir.path().into(),
            "1.0.0",
            Some("/Users/pat".into()),
            &LogFile::default(),
            false,
        )
        .unwrap();
        let name = next.last_session_report().expect("an unclean-exit report");
        assert_eq!(
            CrashReportKind::of_name(name),
            Some(CrashReportKind::UncleanExit)
        );
        let text = next.read(name).unwrap();
        assert!(text.contains("Kind: unclean exit\nVersion: 1.0.0\n"));
        assert!(text.contains(&format!("Session: {}\n", crashed.session)));
        assert!(text.contains(&format!("Started: {}\n", crashed.started)));
        assert!(text.contains("opening ~/report.pdf"));
        assert!(!text.contains("/Users/pat"));
        // Read before this session attached the log: none of it is quoted.
        assert!(!text.contains(&next.session_id));

        // That session ends cleanly: the launch after it reports nothing.
        next.end_session();
        let third = start(dir.path(), "/Users/pat");
        assert_eq!(third.last_session_report(), None);
        assert_eq!(third.list().unwrap().len(), 1);
    }

    /// `tauri dev` shares the installed app's folder: a dev session its
    /// rebuild killed, even one that survived a panic, is no crash for the
    /// installed release of the same version to report.
    #[test]
    fn a_debug_session_that_did_not_end_cleanly_is_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        let dev =
            CrashReporter::start_with(dir.path().into(), "1.0.0", None, &LogFile::default(), true)
                .unwrap();
        let report = dev.panic_report("tokio-runtime-worker", "survived", "src/x.rs:1:1", "");
        dev.write_report(CrashReportKind::Panic, &report).unwrap();
        let marker =
            SessionMarker::decode(&fs::read_to_string(dir.path().join(SESSION_MARKER)).unwrap())
                .unwrap();
        assert!(marker.debug);
        drop(dev); // killed by a rebuild: no end_session

        let release =
            CrashReporter::start_with(dir.path().into(), "1.0.0", None, &LogFile::default(), false)
                .unwrap();
        assert_eq!(release.last_session_report(), None);
        assert_eq!(release.list().unwrap().len(), 1, "only the panic report");
    }

    /// The Windows updater exits the app without `RunEvent::Exit`, so every
    /// update would otherwise greet the new version with a crash notice.
    #[test]
    fn a_marker_left_by_another_version_is_an_update_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        crashed_session(dir.path(), false);
        let updated =
            CrashReporter::start_with(dir.path().into(), "1.0.1", None, &LogFile::default(), false)
                .unwrap();
        assert_eq!(updated.last_session_report(), None);
        assert!(updated.list().unwrap().is_empty());
    }

    #[test]
    fn a_panic_report_covers_its_sessions_unclean_exit() {
        let dir = tempfile::tempdir().unwrap();
        let crashed =
            CrashReporter::start_with(dir.path().into(), "9.9.9", None, &LogFile::default(), false)
                .unwrap();
        let report = crashed.panic_report("main", "boom", "src/lib.rs:1:1", "");
        let panic_name = crashed
            .write_report(CrashReportKind::Panic, &report)
            .unwrap();
        let marker =
            SessionMarker::decode(&fs::read_to_string(dir.path().join(SESSION_MARKER)).unwrap())
                .unwrap();
        drop(crashed);

        let next =
            CrashReporter::start_with(dir.path().into(), "9.9.9", None, &LogFile::default(), false)
                .unwrap();
        assert_eq!(next.last_session_report(), Some(panic_name.as_str()));
        assert_eq!(next.list().unwrap().len(), 1, "no second report");
        // Another session's panic does not cover this one.
        let other = SessionMarker {
            session: "someone-else".into(),
            ..marker
        };
        assert_eq!(
            CrashReportKind::of_name(&next.previous_session_report(&other).unwrap()),
            Some(CrashReportKind::UncleanExit)
        );
    }

    #[test]
    fn ipc_names_cannot_leave_the_reports_folder() {
        let dir = tempfile::tempdir().unwrap();
        let reporter = start(dir.path(), "/Users/pat");
        fs::write(dir.path().join("secret-panic.txt"), "outside").unwrap();
        for name in [
            "../secret-panic.txt",
            "..\\secret-panic.txt",
            "/etc/passwd",
            ".hidden-panic.txt",
            "-panic.txt",
            "notes.txt",
            "session-running",
        ] {
            assert!(reporter.read(name).is_err(), "{name}");
            assert!(reporter.delete(name).is_err(), "{name}");
        }
        assert_eq!(
            reporter.read("20261017T000000.000Z-panic.txt").unwrap_err(),
            "Crash report 20261017T000000.000Z-panic.txt no longer exists."
        );
        assert!(dir.path().join("secret-panic.txt").is_file());
    }

    #[test]
    fn reports_list_newest_first_and_prune_to_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let reporter = start(dir.path(), "/Users/pat");
        // Older than every interface error below, and kept: each kind has
        // its own cap.
        let crash = "20251231T000000.000Z-unclean-exit.txt";
        fs::write(reporter.reports_dir().join(crash), "r").unwrap();
        for index in 0..(MAX_REPORTS_PER_KIND + 3) {
            fs::write(
                reporter
                    .reports_dir()
                    .join(format!("20260101T0000{index:02}.000Z-frontend.txt")),
                "r",
            )
            .unwrap();
        }
        fs::write(reporter.reports_dir().join("README.md"), "kept").unwrap();
        reporter.prune();
        let names: Vec<_> = reporter
            .list()
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names.len(), MAX_REPORTS_PER_KIND + 1);
        assert_eq!(names[0], "20260101T000022.000Z-frontend.txt");
        assert_eq!(
            names[MAX_REPORTS_PER_KIND - 1],
            "20260101T000003.000Z-frontend.txt"
        );
        assert_eq!(names[MAX_REPORTS_PER_KIND], crash);
        assert!(reporter.reports_dir().join("README.md").is_file());
        reporter.delete(&names[0]).unwrap();
        assert_eq!(reporter.list().unwrap().len(), MAX_REPORTS_PER_KIND);
    }

    #[test]
    fn same_millisecond_reports_get_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let reporter = start(dir.path(), "/Users/pat");
        let names: Vec<_> = (0..3)
            .map(|_| reporter.write_report(CrashReportKind::Panic, "x").unwrap())
            .collect();
        let unique: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(unique.len(), 3, "{names:?}");
    }

    /// The env var a child copy of this test binary reads: run the hook
    /// for real in a process of its own, so the parent's hook is untouched.
    const HOOK_CHILD_DIR: &str = "GLASSWORK_CRASH_HOOK_CHILD_DIR";

    /// Installs the real hook in a child process and panics a named thread
    /// there. `cargo test` unwinds, so the child survives the panic; the
    /// release build aborts right after the same hook.
    #[test]
    fn the_installed_hook_writes_a_report_for_a_real_panic() {
        if let Ok(dir) = std::env::var(HOOK_CHILD_DIR) {
            let log = LogFile::default();
            let reporter =
                CrashReporter::start(PathBuf::from(dir), "9.9.9", dirs::home_dir(), &log).unwrap();
            reporter.install_panic_hook();
            let home = dirs::home_dir().unwrap_or_default();
            writeln!(&log, "INFO probe log line from {}/Projects", home.display()).unwrap();
            let message = format!(
                "probe panic reading {}/Documents/budget.xlsx with {SECRET}",
                home.display()
            );
            let joined = std::thread::Builder::new()
                .name("crash-probe".into())
                .spawn(move || panic!("{message}"))
                .unwrap()
                .join();
            assert!(joined.is_err());
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "crash_report::tests::the_installed_hook_writes_a_report_for_a_real_panic",
                "--exact",
                "--nocapture",
            ])
            .env(HOOK_CHILD_DIR, dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let reports: Vec<_> = fs::read_dir(dir.path().join(REPORTS_DIR))
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        assert_eq!(reports.len(), 1, "{reports:?}");
        let text = fs::read_to_string(&reports[0]).unwrap();
        assert!(text.contains("Kind: panic"));
        assert!(text.contains("Thread: crash-probe"));
        assert!(text.contains("probe panic reading ~/Documents/budget.xlsx with [REDACTED]"));
        // `file!()` spells the path as the panic location does on every OS.
        assert!(text.contains(&format!("Location: {}:", file!())));
        // A test build keeps its symbols, so the trace resolves and is kept.
        assert!(text.contains("Backtrace:\n"));
        assert!(text.contains(module_path!().trim_end_matches("::tests")));
        assert!(!text.contains(UNRESOLVED_BACKTRACE));
        assert!(text.contains("probe log line from ~/Projects"));
        assert!(!text.contains(SECRET));
        if let Some(home) = dirs::home_dir().filter(|home| home.as_os_str().len() > 1) {
            assert!(!text.contains(&*home.to_string_lossy()));
        }
    }
}

#[cfg(test)]
mod logging_stdout_controls {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex as StdMutex};
    #[derive(Clone)]
    struct Capture(Arc<StdMutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn registered_full_values_are_scrubbed_on_both_subscriber_sinks() {
        let key = uuid::Uuid::new_v4().simple().to_string();
        crate::llm::redact::remember_stored_secret(&key);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.log");
        let log = LogFile::default();
        log.attach(path.clone()).unwrap();
        let stdout = Arc::new(StdMutex::new(Vec::new()));
        let out = stdout.clone();
        let sub = subscriber(DEFAULT_STDOUT_FILTER, move || Capture(out.clone()), &log);
        let _guard = tracing::subscriber::set_default(sub);
        tracing::warn!(target:"glasswork::llm::openai_compat","Synthetic warning {key}");
        let console = String::from_utf8(stdout.lock().unwrap().clone()).unwrap();
        let disk = std::fs::read_to_string(&path).unwrap();
        assert!(!console.contains(&key));
        assert!(!disk.contains(&key));
        assert!(console.contains("[REDACTED]"));
        assert!(disk.contains("[REDACTED]"));
        println!("LOG_STDOUT registered_full_key_both_sinks_scrubbed=true");
    }
    #[test]
    fn benign_writer_text_and_partial_underlying_writes_are_preserved() {
        struct Short(Vec<u8>);
        impl Write for Short {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                let n = b.len().min(3);
                self.0.extend_from_slice(&b[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let fixtures = [
            "Saved report_v02.docx\n",
            "Sheet1 A1=SUM(B1:B10) 41250.75\n",
            "HTTP 400 model gpt-4o timeout 240s\n",
            "Example api_key=YOUR_API_KEY\n",
            "https://example.test/?sort_key=price&page=2\n",
            "café 東京 😀\n",
        ];
        for text in fixtures {
            let mut writer = RedactingWriter(Short(Vec::new()));
            assert_eq!(writer.write(text.as_bytes()).unwrap(), text.len());
            writer.flush().unwrap();
            assert_eq!(writer.0 .0, text.as_bytes());
        }
        let key = uuid::Uuid::new_v4().simple().to_string();
        crate::llm::redact::remember_stored_secret(&key);
        let mut writer = RedactingWriter(Short(Vec::new()));
        write!(writer, "{}{}", &key[..4], &key[4..]).unwrap();
        assert!(!String::from_utf8_lossy(&writer.0 .0).contains(&key));
        println!("LOG_STDOUT benign_fixtures=6 short_write_sink_preserved=true formatted_parts_scrubbed=true");
    }
    #[test]
    fn metadata_routing_and_sink_errors_are_preserved() {
        struct Routed {
            normal: Arc<StdMutex<Vec<u8>>>,
            warn: Arc<StdMutex<Vec<u8>>>,
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Routed {
            type Writer = Capture;
            fn make_writer(&'a self) -> Capture {
                Capture(self.normal.clone())
            }
            fn make_writer_for(&'a self, metadata: &tracing::Metadata<'_>) -> Capture {
                Capture(if *metadata.level() == tracing::Level::WARN {
                    self.warn.clone()
                } else {
                    self.normal.clone()
                })
            }
        }
        let normal = Arc::new(StdMutex::new(Vec::new()));
        let warn = Arc::new(StdMutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::default();
        log.attach(dir.path().join("synthetic.log")).unwrap();
        let sub = subscriber(
            DEFAULT_STDOUT_FILTER,
            Routed {
                normal: normal.clone(),
                warn: warn.clone(),
            },
            &log,
        );
        let _guard = tracing::subscriber::set_default(sub);
        tracing::warn!(target:"glasswork::llm::openai_compat","routing control");
        assert!(normal.lock().unwrap().is_empty());
        assert!(String::from_utf8_lossy(&warn.lock().unwrap()).contains("routing control"));
        struct Fails;
        impl Write for Fails {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
        }
        let mut writer = RedactingWriter(Fails);
        assert_eq!(
            writer.write(b"ordinary").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            writer.flush().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        println!(
            "LOG_STDOUT metadata_routing_preserved=true write_and_flush_errors_preserved=true"
        );
    }
}
