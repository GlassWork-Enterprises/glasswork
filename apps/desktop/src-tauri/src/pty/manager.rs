use super::output::{OutputFlow, OutputView, READ_BYTES};
use parking_lot::Mutex;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

type PtyResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PtyStatus {
    Running,
    Idle,
    Exited,
    Error,
}

/// The status a session last reported. Exited and Error are final, so a
/// reader that outlives its closed session cannot speak for the next one.
struct StatusReporter {
    current: Mutex<PtyStatus>,
    emit: Box<dyn Fn(PtyStatus) + Send + Sync>,
}

impl StatusReporter {
    /// Reports Idle at once, so the frontend starts in sync.
    fn start(emit: Box<dyn Fn(PtyStatus) + Send + Sync>) -> Self {
        emit(PtyStatus::Idle);
        Self {
            current: Mutex::new(PtyStatus::Idle),
            emit,
        }
    }

    fn report(&self, next: PtyStatus) {
        let mut current = self.current.lock();
        if *current != next && !matches!(*current, PtyStatus::Exited | PtyStatus::Error) {
            *current = next;
            (self.emit)(next);
        }
    }

    fn current(&self) -> PtyStatus {
        *self.current.lock()
    }
}

/// How to start a shell when a session has none.
pub struct ShellRequest {
    pub command: CommandBuilder,
    pub on_status: Box<dyn Fn(PtyStatus) + Send + Sync>,
}

/// Each part has its own lock: a write can block for as long as the program
/// ignores its input, and must not hold up a resize or a close.
struct PtySession {
    writer: Mutex<Box<dyn Write + Send>>,
    #[cfg(unix)]
    cancel_io: std::os::unix::net::UnixStream,
    /// None once closed.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    output: Arc<OutputFlow>,
    status: Arc<StatusReporter>,
}

impl PtySession {
    fn start(request: ShellRequest, view: OutputView) -> PtyResult<Self> {
        let pair = native_pty_system().openpty(PtySize {
            rows: view.rows,
            cols: view.cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        #[cfg(unix)]
        let (io, cancel_io) = super::unix_io::TerminalIo::open(&*pair.master)?;
        #[cfg(unix)]
        let (reader, writer): (Box<dyn Read + Send>, Box<dyn Write + Send>) =
            (Box::new(io.clone()), Box::new(io));
        let child = pair.slave.spawn_command(request.command)?;
        #[cfg(not(unix))]
        let (reader, writer) = (pair.master.try_clone_reader()?, pair.master.take_writer()?);

        let output = Arc::new(OutputFlow::default());
        output.attach(view, || PtyResult::Ok(()))?;
        let status = Arc::new(StatusReporter::start(request.on_status));
        start_threads(reader, output.clone(), status.clone());

        Ok(Self {
            writer: Mutex::new(writer),
            #[cfg(unix)]
            cancel_io,
            master: Mutex::new(Some(pair.master)),
            child: Mutex::new(child),
            output,
            status,
        })
    }

    /// True only while the shell process runs. Reattaching to an exited one
    /// would show a blank terminal that takes no input.
    fn is_live(&self) -> bool {
        matches!(self.child.lock().try_wait(), Ok(None))
    }

    /// Whether something the shell started holds the terminal: the group in
    /// the foreground is then not the shell's own.
    #[cfg(unix)]
    fn runs_a_program(&self) -> bool {
        let foreground = self
            .master
            .lock()
            .as_ref()
            .and_then(|master| master.process_group_leader())
            .and_then(|group| u32::try_from(group).ok());
        foreground.is_some() && foreground != self.child.lock().process_id()
    }

    /// Windows cannot tell.
    #[cfg(not(unix))]
    fn runs_a_program(&self) -> bool {
        false
    }

    fn write(&self, data: &[u8]) -> PtyResult<()> {
        let mut writer = self.writer.lock();
        // Chunk large writes to avoid overflowing the OS PTY input buffer (~4096 bytes on macOS).
        for chunk in data.chunks(1024) {
            writer.write_all(chunk)?;
            writer.flush()?;
        }
        Ok(())
    }

    /// Returns false when the shell can show nothing more.
    fn attach(&self, view: OutputView) -> PtyResult<bool> {
        let (cols, rows) = (view.cols, view.rows);
        self.output.attach(view, || self.resize_shell(cols, rows))
    }

    fn resize(&self, cols: u16, rows: u16) -> PtyResult<()> {
        self.output
            .resize(cols, rows, || self.resize_shell(cols, rows))
    }

    /// Called under the output's lock, so never take that lock while holding
    /// `master`.
    fn resize_shell(&self, cols: u16, rows: u16) -> PtyResult<()> {
        if let Some(master) = self.master.lock().as_ref() {
            master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })?;
        }
        Ok(())
    }

    /// Ends the shell without waiting for the threads. A program that left the
    /// shell's session can hold the terminal open for as long as it likes; the
    /// Unix I/O wakes on close even if the program keeps its terminal open.
    fn close(self: Arc<Self>) {
        self.output.close();
        #[cfg(unix)]
        let _ = self.cancel_io.shutdown(std::net::Shutdown::Both);
        if self.is_live() {
            let _ = self.child.lock().kill();
        }
        self.master.lock().take();
        self.status.report(PtyStatus::Exited);
        // Reaping the shell can wait, and so can dropping the writer, which
        // sends an end-of-file to a terminal that may not be reading.
        std::thread::spawn(move || {
            let _ = self.child.lock().wait();
        });
    }
}

fn start_threads(
    mut reader: Box<dyn Read + Send>,
    output: Arc<OutputFlow>,
    status: Arc<StatusReporter>,
) {
    let last_output = Arc::new(Mutex::new(Instant::now()));

    let sender_output = output.clone();
    let sender = std::thread::spawn(move || sender_output.send_all());

    let (idle_output, idle_status, idle_since) =
        (output.clone(), status.clone(), last_output.clone());
    std::thread::spawn(move || {
        const QUIET: Duration = Duration::from_secs(2);
        loop {
            std::thread::sleep(QUIET);
            match idle_status.current() {
                PtyStatus::Exited | PtyStatus::Error => break,
                // A shell that waits for its view is still printing.
                PtyStatus::Running
                    if idle_since.lock().elapsed() >= QUIET && !idle_output.is_full() =>
                {
                    idle_status.report(PtyStatus::Idle);
                }
                _ => {}
            }
        }
    });

    std::thread::spawn(move || {
        let mut buffer = vec![0u8; READ_BYTES];
        let ending = loop {
            let room = output.wait_for_room();
            match reader.read(&mut buffer[..room]) {
                Ok(0) => break PtyStatus::Exited,
                Ok(count) => {
                    *last_output.lock() = Instant::now();
                    status.report(PtyStatus::Running);
                    output.push(&buffer[..count]);
                }
                Err(error) => {
                    tracing::error!("PTY read error: {error}");
                    break PtyStatus::Error;
                }
            }
        };
        // The last bytes go out before the status that says they are the last.
        output.end();
        let _ = sender.join();
        status.report(ending);
    });
}

/// Every open terminal. The map's lock is held to find a session or start one,
/// never while a session attaches, writes, resizes or closes.
#[derive(Default)]
pub struct PtyManager {
    sessions: Mutex<HashMap<String, Arc<PtySession>>>,
}

impl PtyManager {
    fn session(&self, session_id: &str) -> Option<Arc<PtySession>> {
        self.sessions.lock().get(session_id).cloned()
    }

    /// Attaches `view` to the session's shell, starting one when there is none
    /// alive. Returns true when it started one.
    pub fn reconnect(
        &self,
        session_id: &str,
        view: OutputView,
        shell: impl FnOnce() -> PtyResult<ShellRequest>,
    ) -> PtyResult<bool> {
        let mut sessions = self.sessions.lock();
        while let Some(session) = sessions.get(session_id).cloned() {
            drop(sessions);
            if session.is_live() && session.attach(view.clone())? {
                return Ok(false);
            }
            sessions = self.sessions.lock();
            // Another call may have replaced it meanwhile.
            if sessions
                .get(session_id)
                .is_some_and(|current| Arc::ptr_eq(current, &session))
            {
                sessions.remove(session_id);
            }
            drop(sessions);
            session.close();
            sessions = self.sessions.lock();
        }
        let session = PtySession::start(shell()?, view)?;
        sessions.insert(session_id.to_string(), Arc::new(session));
        tracing::info!("Created PTY session: {session_id}");
        Ok(true)
    }

    #[cfg(all(test, unix))]
    pub fn has_live_session(&self, session_id: &str) -> bool {
        self.session(session_id)
            .is_some_and(|session| session.is_live())
    }

    /// Terminals where a program is in the foreground.
    pub fn running_program_count(&self) -> usize {
        // Out of the lock first: see `sessions`.
        let sessions: Vec<_> = self.sessions.lock().values().cloned().collect();
        sessions
            .iter()
            .filter(|session| session.runs_a_program())
            .count()
    }

    pub fn acknowledge(&self, session_id: &str, view_id: &str, bytes: usize) {
        if let Some(session) = self.session(session_id) {
            session.output.acknowledge(view_id, bytes);
        }
    }

    pub fn detach(&self, session_id: &str, view_id: &str) {
        if let Some(session) = self.session(session_id) {
            session.output.detach(view_id);
        }
    }

    pub fn write(&self, session_id: &str, data: &[u8]) -> PtyResult<()> {
        self.session(session_id)
            .ok_or_else(|| format!("Session not found: {session_id}"))?
            .write(data)
    }

    pub fn resize(&self, session_id: &str, cols: u16, rows: u16) -> PtyResult<()> {
        self.session(session_id)
            .ok_or_else(|| format!("Session not found: {session_id}"))?
            .resize(cols, rows)?;
        tracing::debug!("Resized PTY {session_id} to {cols}x{rows}");
        Ok(())
    }

    pub fn close_session(&self, session_id: &str) {
        let session = self.sessions.lock().remove(session_id);
        if let Some(session) = session {
            session.close();
            tracing::info!("Closed PTY session: {session_id}");
        }
    }
}

/// The user's shell, as a terminal in `cwd` starts it.
pub fn shell_command(cwd: &str) -> CommandBuilder {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| {
        if cfg!(target_os = "windows") {
            "powershell.exe".to_string()
        } else {
            "/bin/bash".to_string()
        }
    });
    let mut command = CommandBuilder::new(shell);
    command.cwd(cwd);
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    // Suppress macOS zsh session save/restore prompts
    command.env("SHELL_SESSIONS_DISABLE", "1");
    // Remove CLAUDECODE so Claude Code CLI works inside GlassWork terminals
    command.env_remove("CLAUDECODE");
    command
}

pub fn resolve_working_directory(working_directory: Option<&str>) -> Result<String, String> {
    let path = match working_directory
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => PathBuf::from(value),
        None => dirs::home_dir().ok_or_else(|| "Home directory not available".to_string())?,
    };

    if !path.exists() {
        return Err(format!(
            "Terminal working directory does not exist: {}",
            path.display()
        ));
    }
    if !path.is_dir() {
        return Err(format!(
            "Terminal working directory is not a directory: {}",
            path.display()
        ));
    }

    Ok(path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::resolve_working_directory;
    use std::path::Path;

    #[test]
    fn resolves_home_for_empty_request() {
        let cwd = resolve_working_directory(None).expect("home directory should resolve");
        assert!(Path::new(&cwd).is_dir());

        let empty = resolve_working_directory(Some("   ")).expect("empty cwd should use home");
        assert_eq!(cwd, empty);
    }

    #[test]
    fn accepts_existing_directory() {
        let temp_dir = std::env::temp_dir();
        let cwd = resolve_working_directory(Some(&temp_dir.to_string_lossy()))
            .expect("temp directory should resolve");
        assert_eq!(cwd, temp_dir.to_string_lossy().to_string());
    }

    #[test]
    fn rejects_missing_directory() {
        let missing = std::env::temp_dir().join(format!(
            "glasswork-missing-terminal-cwd-{}",
            uuid::Uuid::new_v4()
        ));
        let error = resolve_working_directory(Some(&missing.to_string_lossy()))
            .expect_err("missing directory should fail");
        assert!(error.contains("does not exist"));
    }

    #[test]
    fn rejects_file_path() {
        let file = std::env::temp_dir().join(format!(
            "glasswork-terminal-cwd-file-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&file, b"not a directory").expect("failed to create temp file");

        let error = resolve_working_directory(Some(&file.to_string_lossy()))
            .expect_err("file path should fail");
        let _ = std::fs::remove_file(&file);

        assert!(error.contains("not a directory"));
    }
}
