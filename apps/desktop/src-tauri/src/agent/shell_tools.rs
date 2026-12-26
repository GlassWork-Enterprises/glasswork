use super::bash_allowlist::ShellDialect;
use super::capped_output::CappedOutput;
use super::tools::{Tool, ToolIntent, ToolResourceIntent, ToolResult};
use super::types::ToolCategory;
use crate::background_process::{
    kill_process_group, own_process_group, std_command, tokio_command,
};
use crate::managed_programs::{ProgramManager, StartProgram, StopCause};
use crate::security::sandbox::FileOperation;
use crate::security::{assess_shell, ExecutionRisk};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// Wall-clock ceiling for one shell command when the caller names none.
/// The former 60s killed exactly the commands a coding agent most needs to
/// see finish — `cargo test`, `pnpm test`, a cold build — and the model's
/// only recourse was to retry the same command or work around the tool.
pub const DEFAULT_SHELL_TIMEOUT_SECONDS: u64 = 120;

/// Hard ceiling on a per-call override, mirroring the python tool's own
/// 600s cap: a command still running after ten minutes is hung, not slow,
/// and holding the run open on it helps nobody.
pub const MAX_SHELL_TIMEOUT_SECONDS: u64 = 600;

/// How long the pipe readers keep draining after the shell itself is gone.
/// Bounded on purpose: a backgrounded grandchild inherits the write end of
/// the pipes, so EOF is not guaranteed and an unbounded await would hang
/// the run on a command that already exited.
const READER_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Read size for the pipe readers. Large enough that a chatty build does
/// not thrash the loop, small enough that partial output lands promptly.
const PIPE_CHUNK_BYTES: usize = 16 * 1024;

/// Resolve the per-call timeout from tool input, clamped to
/// `1..=MAX_SHELL_TIMEOUT_SECONDS`. Pure and named so the clamp is
/// testable without spawning a process. Accepts the `timeout_seconds`
/// spelling the python tool uses plus the `timeoutSeconds` and `timeout`
/// aliases models reach for — the same tolerance `executionMode` /
/// `execution_mode` already gets below.
pub fn resolve_shell_timeout_secs(input: &serde_json::Value, default_secs: u64) -> u64 {
    let requested = input
        .get("timeout_seconds")
        .or_else(|| input.get("timeoutSeconds"))
        .or_else(|| input.get("timeout"))
        .and_then(|value| value.as_f64())
        // Zero, negative and NaN are malformed arguments, not a request for
        // an instant kill: fall back to the default rather than guaranteeing
        // failure.
        .filter(|secs| *secs > 0.0);
    let secs = match requested {
        // Round up so a fractional second never truncates to zero. A float
        // too large for u64 saturates at u64::MAX, which the clamp catches.
        Some(secs) => secs.ceil() as u64,
        None => default_secs,
    };
    secs.clamp(1, MAX_SHELL_TIMEOUT_SECONDS)
}

pub fn classify_shell_command(cmd: &str) -> ToolCategory {
    match assess_shell("Workroom", cmd).risk {
        ExecutionRisk::Read => ToolCategory::Read,
        ExecutionRisk::Write => ToolCategory::Write,
        ExecutionRisk::Destructive => ToolCategory::Destructive,
    }
}

pub fn shell_command_requires_trust(cmd: &str) -> bool {
    assess_shell("Workroom", cmd).requires_trust
}

/// Only an explicit request reaches a container. The risk class alone
/// used to: every Destructive command went to `alpine:3.20` with no
/// network whenever `docker --version` answered, so `rm -rf target &&
/// cargo build` failed for want of cargo.
fn wants_container(command: &str, execution_mode: &str) -> bool {
    execution_mode == "container"
        || (matches!(
            assess_shell("Workroom", command).risk,
            ExecutionRisk::Write | ExecutionRisk::Destructive
        ) && std::env::var("GLASSWORK_SANDBOX_HIGH_RISK").ok().as_deref() == Some("1"))
}

/// The host shell on `command`, as both `run` and `start` launch it: login
/// PATH, secrets withheld when asked, closed input, and a process group of
/// its own. The caller connects the output.
pub(crate) fn host_command(
    command: &str,
    cwd: Option<&str>,
    scrub_env: bool,
) -> tokio::process::Command {
    // The gate classified this command in the same dialect's grammar.
    let (shell, shell_args) = ShellDialect::host().invocation();
    let mut cmd = tokio_command(shell);
    if scrub_env {
        crate::background_process::scrub_secret_env(&mut cmd);
    }
    // Python block-buffers stdout on a pipe, so a script killed at the
    // timeout would otherwise lose everything it printed.
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.args(shell_args)
        .arg(command)
        // Closed, not inherited: an interactive prompt reads EOF and the
        // command fails fast instead of blocking until the timeout on input
        // nobody is there to type. The tool description promises this.
        .stdin(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    own_process_group(&mut cmd);
    cmd
}

pub async fn run_shell_command(
    command: &str,
    cwd: Option<&str>,
    execution_mode: &str,
    timeout_secs: u64,
    scrub_env: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> ToolResult {
    if wants_container(command, execution_mode) {
        match execute_in_container(command, cwd, timeout_secs, cancel_flag.clone()).await {
            Some(result) => return result,
            None if execution_mode == "container" => {
                return ToolResult::error(
                    "Container execution was requested, but Docker or Podman is not available."
                        .to_string(),
                );
            }
            None => {
                // The only other way here is GLASSWORK_SANDBOX_HIGH_RISK=1,
                // an explicit request for isolation. Quietly running on the
                // host instead is the one outcome the user cannot have asked
                // for.
                return ToolResult::error(
                    "GLASSWORK_SANDBOX_HIGH_RISK=1 requires container isolation for this \
                     command, but Docker or Podman is not available. Start a container \
                     runtime, or unset the variable to allow host execution."
                        .to_string(),
                );
            }
        }
    }

    let mut cmd = host_command(command, cwd, scrub_env);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // Without kill_on_drop, letting the timeout drop this future leaves the
    // child running detached: the agent reports a timeout and moves on while
    // the process keeps its CPU, file handles and locks. kill_on_drop reaches
    // `sh` alone; the process group lets a timeout reach what `sh` started.
    cmd.kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => return ToolResult::error(format!("Failed to execute command: {}", error)),
    };

    // Drain the pipes into shared accumulators rather than awaiting
    // `Command::output()`. `output()` buffers everything behind a single
    // future, so a timeout that drops it discards every byte the command
    // already produced — precisely the failing-test output a coding agent
    // needs from a run that hung. Accumulating as bytes arrive keeps the
    // partial output readable after the kill.
    //
    // One task per pipe, running concurrently: draining stdout to EOF before
    // touching stderr would deadlock any child that fills the stderr pipe
    // buffer while we are still waiting on stdout.
    let stdout_buffer = Arc::new(Mutex::new(CappedOutput::default()));
    let stderr_buffer = Arc::new(Mutex::new(CappedOutput::default()));
    let stdout_reader = child
        .stdout
        .take()
        .map(|pipe| tokio::spawn(drain_pipe(pipe, Arc::clone(&stdout_buffer))));
    let stderr_reader = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(drain_pipe(pipe, Arc::clone(&stderr_buffer))));

    // Prefer a process exit when exit and Stop become observable together:
    // normal completion has already won in that case and must not be
    // rewritten as cancellation. Otherwise Stop reaches the run-owned
    // process group, and this function does not return until the shell has
    // been reaped and its pipes have been drained.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    let waited = tokio::select! {
        biased;
        status = child.wait() => ShellWait::Completed(status),
        _ = wait_for_cancellation(cancel_flag.clone()), if cancel_flag.is_some() => ShellWait::Cancelled,
        _ = tokio::time::sleep_until(deadline) => ShellWait::TimedOut,
    };
    match waited {
        ShellWait::Completed(Ok(status)) => {
            // The process is gone, so the readers reach EOF on their own;
            // finish them so bytes written just before exit are not lost.
            // Concurrently, so the drain grace is paid once, not twice.
            tokio::join!(finish_reader(stdout_reader), finish_reader(stderr_reader));
            let stdout = captured_text(&stdout_buffer);
            let stderr = captured_text(&stderr_buffer);

            if status.success() {
                ToolResult::ok(if stderr.is_empty() {
                    stdout
                } else {
                    format!("{}\n{}", stdout, stderr)
                })
            } else {
                let ending = format!(
                    "{}\n{}",
                    failed_command_ending(&status),
                    super::tools::PROCESS_FAILURE_RECOVERY
                );
                ToolResult::error(if stderr.trim().is_empty() {
                    ending
                } else {
                    format!("{ending}\n{stderr}")
                })
                .with_output(stdout)
            }
        }
        ShellWait::Completed(Err(error)) => {
            ToolResult::error(format!("Failed to execute command: {}", error))
        }
        ending @ (ShellWait::Cancelled | ShellWait::TimedOut) => {
            // Kill the whole group first: `sh` forks the real command for a
            // heredoc or a `cd X && cmd` list, and killing `sh` alone would
            // leave it running and competing with the model's retry. The
            // child is unreaped here, so its pid (the group id) cannot have
            // been reused. A normal exit is left alone on purpose.
            //
            // Then kill and reap `sh` so the readers see EOF and can flush
            // what is still sitting in the pipe buffers; `finish_reader`
            // guarantees they are torn down whether or not that EOF arrives.
            if let Some(pid) = child.id() {
                kill_process_group(pid);
            }
            let _ = child.kill().await;
            tokio::join!(finish_reader(stdout_reader), finish_reader(stderr_reader));
            let stdout = captured_text(&stdout_buffer);
            let stderr = captured_text(&stderr_buffer);
            let message = match ending {
                ShellWait::Cancelled => cancellation_message(&stdout, &stderr),
                ShellWait::TimedOut => timeout_message(timeout_secs, &stdout, &stderr),
                ShellWait::Completed(_) => unreachable!(),
            };
            ToolResult::error(message).with_output(stdout)
        }
    }
}

enum ShellWait {
    Completed(std::io::Result<std::process::ExitStatus>),
    Cancelled,
    TimedOut,
}

pub(super) async fn wait_for_cancellation(cancel_flag: Option<Arc<AtomicBool>>) {
    let Some(cancel_flag) = cancel_flag else {
        std::future::pending::<()>().await;
        return;
    };
    while !cancel_flag.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Read one pipe to EOF, appending each chunk to the shared accumulator,
/// which bounds what it keeps (`capped_output`).
/// A read error ends the task: it means the writer is gone, and whatever
/// was already captured is still worth returning.
pub(super) async fn drain_pipe<R>(mut pipe: R, sink: Arc<Mutex<CappedOutput>>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let mut chunk = vec![0u8; PIPE_CHUNK_BYTES];
    loop {
        // The read is bound in its own statement so the `&mut chunk` borrow
        // ends before the shared borrow that copies out of it.
        let read = match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        sink.lock().push(&chunk[..read]);
    }
}

/// Await a reader task for at most [`READER_DRAIN_GRACE`], then abort it.
/// The grace lets buffered bytes land; the abort is what stops a
/// grandchild that inherited the pipe's write end from pinning the task —
/// and the run — open forever.
pub(super) async fn finish_reader(task: Option<tokio::task::JoinHandle<()>>) {
    let Some(task) = task else {
        return;
    };
    let abort = task.abort_handle();
    if tokio::time::timeout(READER_DRAIN_GRACE, task)
        .await
        .is_err()
    {
        abort.abort();
    }
}

pub(super) fn captured_text(buffer: &Arc<Mutex<CappedOutput>>) -> String {
    buffer.lock().text()
}

/// How a command that ran ended in failure, in the words
/// `runEventPresentation.ts` matches (COMMAND_EXIT_PATTERN; EXIT LOCK in
/// `tests/contract_locks.rs`). On Unix a status has no exit code only when a
/// signal ended the process, so it names the signal instead of claiming the
/// code was "unknown".
fn failed_command_ending(status: &std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("Command exited with code {code}.");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("Command was killed by signal {signal}.");
        }
    }
    "Command ended without an exit code.".to_string()
}

/// Name the limit that fired and how to raise it. The former bare "Command
/// timed out" told the model nothing it could act on, so it retried the
/// identical command and burned the same budget again.
/// Claims captured output only when there is some: a program that buffers
/// its output on a pipe loses it all when killed.
fn cancellation_message(partial_stdout: &str, partial_stderr: &str) -> String {
    let mut message =
        "Command cancelled by user; the run-owned process was killed and reaped.".to_string();
    if !partial_stderr.trim().is_empty() {
        message.push_str("\nPartial stderr before the kill:\n");
        message.push_str(partial_stderr);
    }
    if !partial_stdout.trim().is_empty() {
        message.push_str("\nOutput captured before the kill is included.");
    }
    message.push_str("\nFiles or external state may have changed before cancellation. Do not retry a user-cancelled command without renewed instruction.");
    message
}

fn timeout_message(timeout_secs: u64, partial_stdout: &str, partial_stderr: &str) -> String {
    let captured = if partial_stdout.trim().is_empty() && partial_stderr.trim().is_empty() {
        "Nothing was captured before the kill (a program that buffers its output on a \
         pipe loses it when killed)."
    } else {
        "Output captured before the kill is included."
    };
    let mut message = format!(
        "Command killed after {timeout_secs}s: it hit the shell tool's timeout, not a \
         limit of its own. Re-run with a larger `timeout_seconds` (maximum \
         {MAX_SHELL_TIMEOUT_SECONDS}s) if the command genuinely needs longer, or narrow \
         what it does. {captured} {}",
        super::tools::PROCESS_FAILURE_RECOVERY
    );
    if !partial_stderr.trim().is_empty() {
        message.push_str("\nPartial stderr before the kill:\n");
        message.push_str(partial_stderr);
    }
    message
}

/// How long `start` collects first output before it answers.
const START_OUTPUT_WAIT: Duration = Duration::from_secs(3);

/// Longest `label` a program may carry: it is one quiet line in the thread.
const MAX_LABEL_CHARS: usize = 40;

/// The actions that leave a program running or reach one, with the thread
/// whose programs they reach.
struct ThreadPrograms {
    manager: Arc<ProgramManager>,
    thread_id: String,
}

pub struct ShellTool {
    /// Used when the call does not name a `timeout_seconds` of its own.
    default_timeout_secs: u64,
    default_cwd: Option<String>,
    /// Withhold secret-shaped environment variables from the child. Every
    /// run's shell sets it (`tool_registry::shell_scrubs_secret_env`).
    scrub_secret_env: bool,
    /// Set by the owning run when Stop is requested. This is deliberately
    /// scoped to one run; no global process lookup or app-process signal is
    /// used.
    cancel_flag: Option<Arc<AtomicBool>>,
    /// Present in Code mode only: `start`, `check` and `stop` exist.
    programs: Option<ThreadPrograms>,
}

impl ShellTool {
    pub fn new() -> Self {
        Self {
            default_timeout_secs: DEFAULT_SHELL_TIMEOUT_SECONDS,
            default_cwd: None,
            scrub_secret_env: false,
            cancel_flag: None,
            programs: None,
        }
    }

    pub fn with_cwd(cwd: Option<String>) -> Self {
        Self {
            default_timeout_secs: DEFAULT_SHELL_TIMEOUT_SECONDS,
            default_cwd: cwd,
            scrub_secret_env: false,
            cancel_flag: None,
            programs: None,
        }
    }

    /// Opt this tool's child processes out of inheriting credentials.
    pub fn with_secret_env_scrub(mut self, scrub: bool) -> Self {
        self.scrub_secret_env = scrub;
        self
    }

    pub fn stopped_by(mut self, cancel_flag: Arc<AtomicBool>) -> Self {
        self.cancel_flag = Some(cancel_flag);
        self
    }

    /// Offer `start`, `check` and `stop` on `thread_id`'s programs.
    pub(crate) fn with_programs(mut self, manager: Arc<ProgramManager>, thread_id: String) -> Self {
        self.programs = Some(ThreadPrograms { manager, thread_id });
        self
    }

    /// The folder a call runs in. A relative cwd joins the project
    /// directory, as the gate joins it, so the folder that runs is the folder
    /// it judged. A cwd that is not a directory is refused: replacing it with
    /// the project directory ran the command somewhere the model did not ask,
    /// without a word.
    fn folder(&self, input: &serde_json::Value) -> Result<Option<String>, ToolResult> {
        let Some(requested) = input.get("cwd").and_then(|v| v.as_str()) else {
            return Ok(self.default_cwd.clone());
        };
        let resolved = super::path_util::resolve_path(requested, self.default_cwd.as_deref());
        if !resolved.is_dir() {
            return Err(ToolResult::error(format!(
                "cwd `{requested}` is not an existing directory. Omit cwd to run in the \
                 project working directory."
            )));
        }
        Ok(Some(resolved.to_string_lossy().into_owned()))
    }

    fn stop_requested(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    async fn start_program(
        &self,
        programs: &ThreadPrograms,
        input: &serde_json::Value,
    ) -> ToolResult {
        let (command, label) = match start_request(input) {
            Ok(request) => request,
            Err(error) => return ToolResult::error(error),
        };
        if wants_container(command, execution_mode(input)) {
            return ToolResult::error(
                "A program that keeps running cannot run in a container, which this command \
                 needs, so nothing was started. Use run.",
            );
        }
        let folder = match self.folder(input) {
            Ok(folder) => folder,
            Err(refused) => return refused,
        };
        if self.stop_requested() {
            return ToolResult::error("The run was stopped, so nothing was started.");
        }
        let started = programs.manager.start(StartProgram {
            thread_id: programs.thread_id.clone(),
            label,
            run: self.cancel_flag.clone(),
            command: host_command(command, folder.as_deref(), self.scrub_secret_env),
            folder: folder.map(PathBuf::from),
        });
        let id = match started {
            Ok(id) => id,
            Err(error) => return ToolResult::error(error),
        };
        let deadline = tokio::time::Instant::now() + START_OUTPUT_WAIT;
        while tokio::time::Instant::now() < deadline
            && !self.stop_requested()
            && programs.manager.is_running(&programs.thread_id, &id)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        program_report(programs.manager.check(&programs.thread_id, &id), true)
    }

    async fn stop_program(&self, programs: &ThreadPrograms, id: &str) -> ToolResult {
        let (manager, thread_id, id) = (
            programs.manager.clone(),
            programs.thread_id.clone(),
            id.to_string(),
        );
        let stopped = tokio::task::spawn_blocking(move || {
            manager.stop(&thread_id, &id, StopCause::Agent)?;
            manager.check(&thread_id, &id)
        })
        .await
        .unwrap_or_else(|error| Err(format!("The program could not be stopped: {error}")));
        program_report(stopped, false)
    }
}

fn execution_mode(input: &serde_json::Value) -> &str {
    input
        .get("executionMode")
        .or_else(|| input.get("execution_mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("local")
}

/// The command and one-line label of a `start` call.
fn start_request(input: &serde_json::Value) -> Result<(&str, String), String> {
    let text = |key: &str| {
        input
            .get(key)
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
    };
    let command = text("command").ok_or("start needs a `command`.")?;
    let label = text("label")
        .ok_or("start needs a `label`: a short plain-English name such as \"Preview\".")?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(format!(
            "The label is too long: use at most {MAX_LABEL_CHARS} characters, such as \"Preview\"."
        ));
    }
    Ok((command, label))
}

/// The id of a `check` or `stop` call, which may carry nothing else: these
/// two run without asking (`ToolGate::is_program_control`), so neither may
/// bring a command along. None for every other call.
pub(crate) fn program_control_id(input: &serde_json::Value) -> Option<Result<&str, String>> {
    let action = input.get("action").and_then(|value| value.as_str())?;
    if !matches!(action, "check" | "stop") {
        return None;
    }
    let extra = input.as_object().and_then(|fields| {
        fields
            .iter()
            .find(|(key, value)| !matches!(key.as_str(), "action" | "id") && !value.is_null())
    });
    if let Some((key, _)) = extra {
        return Some(Err(format!(
            "{action} takes only an `id`, so this call was refused for carrying `{key}`. Use run \
             or start for a command."
        )));
    }
    Some(
        input
            .get("id")
            .and_then(|value| value.as_str())
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| format!("{action} needs the `id` that start returned.")),
    )
}

/// What the model reads about a program. A program that failed while `start`
/// was still watching is a failed call: the agent must not report a preview.
fn program_report(
    checked: Result<(crate::managed_programs::ProgramView, String), String>,
    starting: bool,
) -> ToolResult {
    let (view, output) = match checked {
        Ok(checked) => checked,
        Err(error) => return ToolResult::error(error),
    };
    let output = if output.trim().is_empty() {
        "No new output.".to_string()
    } else {
        format!("New output:\n{output}")
    };
    let name = format!("{} (id {})", view.label, view.id);
    match view.reason {
        None => ToolResult::ok(format!("{name} is running.\n{output}")),
        Some(reason) if starting => ToolResult::error(format!(
            "{name} is not running: it ended right after it started. {reason} Anything it left \
             in the background was ended with it, so start a server in the foreground, without \
             `&`.\n{output}"
        )),
        Some(reason) => ToolResult::ok(format!("{name} has ended. {reason}\n{output}")),
    }
}

impl Default for ShellTool {
    fn default() -> Self {
        Self::new()
    }
}

// Failed results bypass projection, so only success promises a slice.
// Code mode has no Python tool; the preference remains conditional.
// On Unix the runtime_info probe returns a constant, so the
// description states it and tells the model not to spend a call.
const DESCRIPTION: &str =
    "Run commands through `sh -c` (Windows: `powershell -NoProfile -NonInteractive -Command`). \
    On macOS and Linux this is POSIX `sh`, not Bash: write portable sh (no arrays, `[[ ]]`, \
    process substitution or `pipefail`; macOS ships BSD `sed -i ''`, `find` and `date`); \
    action=runtime_info only restates this, so do not call it first. On Windows, call \
    action=runtime_info before version-specific PowerShell syntax. \
    Windows PowerShell does not imply Bash, Unix commands, pwsh, or PowerShell 7 support. \
    Prefer the python tool when available; without it, run multi-line Python as `python3 - <<'EOF'`. \
    cwd must be an existing directory; a relative cwd starts from the project directory. \
    stdin is closed: pass non-interactive flags. Timeout: 120s default, 600s maximum. \
    On timeout under `sh`, everything the command started is killed with it (under PowerShell, only the shell is). \
    Large output is truncated head-and-tail; on success result_slice retrieves the middle. \
    Run scripts directly: piping through head can hide script failures behind a successful pipeline exit. \
    Use distinct source/output names; case-only differences may identify the same file.";

/// The description where `start`, `check` and `stop` exist.
static DESCRIPTION_WITH_PROGRAMS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "{DESCRIPTION} \
         Use action=start for a server or a watcher, which keeps running after this call and \
         after the run, and run for anything that ends. start takes command, cwd and a short \
         plain-English label the user reads, such as \"Preview\"; start it in the foreground, \
         without `&`, on localhost, and let it print its http://localhost:PORT address, which \
         gives the user an Open button. action=check with its id returns whether it is alive and \
         its new output: check before saying a preview works. action=stop with its id ends it: \
         stop what you no longer need. A thread may have {} running.",
        crate::managed_programs::MAX_RUNNING_PER_THREAD
    )
});

#[async_trait]
impl Tool for ShellTool {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        if self.programs.is_some() {
            &DESCRIPTION_WITH_PROGRAMS
        } else {
            DESCRIPTION
        }
    }

    fn category(&self) -> ToolCategory {
        // Shell syntax and interpreters cannot be proven read-only by the
        // command-risk heuristic. Keep that heuristic for Work/Code prompts;
        // the static capability excludes this tool from Plan entirely.
        ToolCategory::Write
    }

    fn executes_arbitrary_code(&self) -> bool {
        true
    }

    fn validate_input(&self, input: &serde_json::Value) -> Result<(), String> {
        let action = input.get("action").and_then(|v| v.as_str());
        if self.programs.is_none() {
            return Ok(());
        }
        // Before the approval card: a call that cannot start must not ask.
        if action == Some("start") {
            start_request(input)?;
        }
        match program_control_id(input) {
            Some(Err(error)) => Err(error),
            _ => Ok(()),
        }
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        if self.programs.is_some() && matches!(program_control_id(input), Some(Ok(_))) {
            return ToolIntent::new(ToolCategory::Read);
        }
        let cmd = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
        // The gate judges the command's text and, as a read, the folder it
        // runs in: `cat config` from inside `~/.ssh` names no protected path.
        ToolIntent::new(classify_shell_command(cmd))
            .with_resource(ToolResourceIntent::ShellCommand(cmd.to_string()))
            .touching_arg(input, "cwd", FileOperation::Read)
    }

    fn side_effects(&self) -> &str {
        "Executes arbitrary shell commands which may modify the filesystem, install packages, or interact with external services"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        let mut schema = serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["run", "runtime_info"], "description": "Defaults to run; runtime_info executes only a built-in shell/version probe and does not require command." },
                "command": {
                    "type": "string",
                    "description": "The shell command to execute"
                },
                "cwd": {
                    "type": "string",
                    "description": "Working directory; a relative path starts from the project working directory. Must already exist: a call naming one that does not is refused. Omit it to run in the project working directory."
                },
                "timeout_seconds": {
                    "type": "number",
                    "description": "Seconds before the command is killed. Defaults to 120; anything above 600 is clamped to 600. Raise it for builds and test suites."
                },
                "executionMode": {
                    "type": "string",
                    "enum": ["local", "container"],
                    "description": "Use container for high-risk or untrusted automation when Docker/Podman is available"
                }
            },
            "required": []
        });
        if self.programs.is_some() {
            schema["properties"]["action"] = serde_json::json!({
                "type": "string",
                "enum": ["run", "runtime_info", "start", "check", "stop"],
                "description": "Defaults to run; runtime_info executes only a built-in shell/version probe and does not require command. start leaves command running and returns its id; check and stop take only that id."
            });
            schema["properties"]["label"] = serde_json::json!({
                "type": "string",
                "description": "start only: what this is, in one to three plain words the user reads, such as \"Preview\""
            });
            schema["properties"]["id"] = serde_json::json!({
                "type": "string",
                "description": "check and stop only: the id start returned"
            });
        }
        schema
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let action = input
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("run");
        if action == "runtime_info" {
            let probe = if cfg!(windows) {
                "[ordered]@{shell='Windows PowerShell';version=$PSVersionTable.PSVersion.ToString();executable=(Get-Process -Id $PID).Path;platform='windows';syntax='PowerShell';profilesLoaded=$false} | ConvertTo-Json -Compress"
            } else {
                "printf '%s\\n' 'shell=sh' 'syntax=POSIX sh' 'version=unknown (POSIX sh has no portable version query)'; command -v sh; uname -s"
            };
            return run_shell_command(
                probe,
                self.default_cwd.as_deref(),
                "local",
                10,
                self.scrub_secret_env,
                self.cancel_flag.clone(),
            )
            .await;
        }
        if let Some(programs) = &self.programs {
            if action == "start" {
                return self.start_program(programs, &input).await;
            }
            match program_control_id(&input) {
                Some(Ok(id)) if action == "stop" => return self.stop_program(programs, id).await,
                Some(Ok(id)) => {
                    return program_report(programs.manager.check(&programs.thread_id, id), false)
                }
                Some(Err(error)) => return ToolResult::error(error),
                None => {}
            }
        }
        if action != "run" {
            return ToolResult::error("Unknown shell action; use run or runtime_info");
        }
        let command = match input.get("command").and_then(|v| v.as_str()) {
            Some(cmd) => cmd,
            None => return ToolResult::error("Missing 'command' parameter"),
        };

        let cwd = match self.folder(&input) {
            Ok(cwd) => cwd,
            Err(refused) => return refused,
        };
        let timeout_secs = resolve_shell_timeout_secs(&input, self.default_timeout_secs);
        run_shell_command(
            command,
            cwd.as_deref(),
            execution_mode(&input),
            timeout_secs,
            self.scrub_secret_env,
            self.cancel_flag.clone(),
        )
        .await
    }
}

fn container_runtime() -> Option<&'static str> {
    ["docker", "podman"].into_iter().find(|runtime| {
        std_command(runtime)
            .arg("--version")
            .output()
            .map(|output| {
                output.status.success() || !output.stdout.is_empty() || !output.stderr.is_empty()
            })
            .unwrap_or(false)
    })
}

async fn execute_in_container(
    command: &str,
    cwd: Option<&str>,
    timeout_secs: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Option<ToolResult> {
    if cfg!(target_os = "windows") {
        return None;
    }
    let runtime = container_runtime()?;
    let host_cwd = cwd
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())?;
    if !host_cwd.is_dir() {
        return Some(ToolResult::error(format!(
            "Container working directory does not exist: {}",
            host_cwd.display()
        )));
    }
    let image = std::env::var("GLASSWORK_SANDBOX_IMAGE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "alpine:3.20".to_string());
    let volume = format!("{}:/workspace", host_cwd.display());
    let container_name = format!("glasswork-shell-{}", uuid::Uuid::new_v4().simple());
    let args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "--name".to_string(),
        container_name.clone(),
        "-i".to_string(),
        "--network".to_string(),
        "none".to_string(),
        "-v".to_string(),
        volume,
        "-w".to_string(),
        "/workspace".to_string(),
        image.clone(),
        "sh".to_string(),
        "-lc".to_string(),
        command.to_string(),
    ];

    let mut cmd = tokio_command(runtime);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    own_process_group(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            return Some(ToolResult::error(format!(
                "Failed to execute container command: {error}"
            )))
        }
    };
    let stdout_buffer = Arc::new(Mutex::new(CappedOutput::default()));
    let stderr_buffer = Arc::new(Mutex::new(CappedOutput::default()));
    let stdout_reader = child
        .stdout
        .take()
        .map(|pipe| tokio::spawn(drain_pipe(pipe, Arc::clone(&stdout_buffer))));
    let stderr_reader = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(drain_pipe(pipe, Arc::clone(&stderr_buffer))));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    let waited = tokio::select! {
        biased;
        status = child.wait() => ShellWait::Completed(status),
        _ = wait_for_cancellation(cancel_flag.clone()), if cancel_flag.is_some() => ShellWait::Cancelled,
        _ = tokio::time::sleep_until(deadline) => ShellWait::TimedOut,
    };

    let result = match waited {
        ShellWait::Completed(Ok(status)) => {
            tokio::join!(finish_reader(stdout_reader), finish_reader(stderr_reader));
            let stdout = captured_text(&stdout_buffer);
            let stderr = captured_text(&stderr_buffer);
            let output = if stderr.is_empty() {
                stdout
            } else {
                format!("{stdout}\n{stderr}")
            };
            if status.success() {
                ToolResult::ok(format!(
                    "Executed in {runtime} sandbox ({image}).\n{output}"
                ))
            } else {
                ToolResult::error(format!(
                    "{runtime} sandbox command failed with {}\n{}",
                    failed_command_ending(&status),
                    super::tools::PROCESS_FAILURE_RECOVERY
                ))
                .with_output(output)
            }
        }
        ShellWait::Completed(Err(error)) => {
            ToolResult::error(format!("Failed to execute container command: {error}"))
        }
        ending @ (ShellWait::Cancelled | ShellWait::TimedOut) => {
            // Address the exact run-owned container by its generated name.
            // Never signal the app, daemon, or another run's container.
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                tokio_command(runtime)
                    .args(["rm", "-f", container_name.as_str()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            )
            .await;
            if let Some(pid) = child.id() {
                kill_process_group(pid);
            }
            let _ = child.kill().await;
            tokio::join!(finish_reader(stdout_reader), finish_reader(stderr_reader));
            let stdout = captured_text(&stdout_buffer);
            let stderr = captured_text(&stderr_buffer);
            let message = match ending {
                ShellWait::Cancelled => cancellation_message(&stdout, &stderr),
                ShellWait::TimedOut => timeout_message(timeout_secs, &stdout, &stderr),
                ShellWait::Completed(_) => unreachable!(),
            };
            ToolResult::error(message).with_output(stdout)
        }
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    /// 64 MiB through a real pipe: the command still finishes, the model is
    /// told what was dropped, and the result stays near the cap.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_floods_its_output_is_capped_while_it_runs() {
        use super::super::capped_output::KEPT_BYTES_PER_END;
        let command =
            "echo START; dd if=/dev/zero bs=1048576 count=64 2>/dev/null | tr '\\0' x; echo END";
        let result = super::run_shell_command(command, None, "host", 60, true, None).await;
        assert!(result.success, "{:?}", result.error);
        let output = result.output.unwrap();
        assert!(output.len() < 2 * KEPT_BYTES_PER_END + 1024);
        assert!(output.starts_with("START\nx"));
        assert!(output.contains("xEND\n"));
        let dropped = 64 * 1024 * 1024 + "START\nEND\n".len() - 2 * KEPT_BYTES_PER_END;
        assert!(output.contains(&format!("[{dropped} bytes of output were dropped here")));
    }

    use crate::background_process::is_secret_env_name;

    /// The whole life of a preview through the tool the agent calls: started,
    /// read, still answering after its run's tool is gone, and stopped by the
    /// next run in the same thread.
    #[tokio::test]
    async fn a_started_server_outlives_its_run_and_stops_by_id() {
        use crate::managed_programs::tests::{fixture_command, Fixture, Server};
        let programs = Fixture::new();
        let tool = |thread: &str| {
            ShellTool::new()
                .stopped_by(Arc::default())
                .with_programs(programs.manager.clone(), thread.into())
        };
        let started = tool("thread")
            .execute(json!({
                "action": "start",
                "command": fixture_command("fixture_server"),
                "label": "  Preview\n",
            }))
            .await;
        assert!(started.success, "{:?}", started.error);
        let id = programs.manager.list("thread")[0].id.clone();
        let text = started.output.unwrap();
        assert!(
            text.starts_with(&format!("Preview (id {id}) is running.\n")),
            "{text}"
        );
        // That run's tool is gone. The program is not.
        let server = Server::reach(&programs.manager, "thread", &id);
        assert!(server.answers());

        for action in ["check", "stop"] {
            let foreign = tool("other")
                .execute(json!({ "action": action, "id": id }))
                .await;
            assert!(foreign.error.unwrap().contains("in this thread"));
            let loaded = tool("thread")
                .execute(json!({ "action": action, "id": id, "command": "echo hi" }))
                .await;
            assert!(loaded.error.unwrap().contains("carrying `command`"));
        }
        let checked = tool("thread")
            .execute(json!({ "action": "check", "id": id }))
            .await;
        assert!(checked.output.unwrap().contains("is running."));
        assert!(server.answers());

        let stopped = tool("thread")
            .execute(json!({ "action": "stop", "id": id }))
            .await;
        assert!(stopped
            .output
            .unwrap()
            .contains("has ended. The agent stopped it."));
        server.assert_gone();
    }

    /// Without Code's programs the tool is the one it was: `run` and
    /// `runtime_info`, no new field, no word of the rest.
    #[tokio::test]
    async fn only_code_is_offered_start_check_and_stop() {
        use crate::managed_programs::tests::Fixture;
        let programs = Fixture::new();
        let work = ShellTool::new();
        let code = ShellTool::new().with_programs(programs.manager.clone(), "thread".into());
        let actions =
            |tool: &ShellTool| tool.parameters_schema()["properties"]["action"]["enum"].clone();
        assert_eq!(actions(&work), json!(["run", "runtime_info"]));
        assert_eq!(
            actions(&code),
            json!(["run", "runtime_info", "start", "check", "stop"])
        );
        assert!(!work.description().contains("action=start"));
        for rule in [
            "action=start",
            "for anything that ends",
            "check before",
            "stop what",
        ] {
            assert!(code.description().contains(rule), "{rule}");
        }
        let refused = work
            .execute(json!({ "action": "start", "command": "echo hi", "label": "Hi" }))
            .await;
        assert!(refused.error.unwrap().contains("Unknown shell action"));
    }

    #[tokio::test]
    async fn a_start_that_cannot_work_says_so() {
        use crate::managed_programs::tests::Fixture;
        let programs = Fixture::new();
        let code = ShellTool::new().with_programs(programs.manager.clone(), "thread".into());
        for (input, reason) in [
            (
                json!({ "action": "start", "label": "Preview" }),
                "`command`",
            ),
            (
                json!({ "action": "start", "command": "echo hi" }),
                "`label`",
            ),
            (
                json!({ "action": "start", "command": "echo hi", "label": "a".repeat(41) }),
                "too long",
            ),
            (json!({ "action": "check" }), "`id`"),
        ] {
            assert!(code.validate_input(&input).unwrap_err().contains(reason));
            assert!(code.execute(input).await.error.unwrap().contains(reason));
        }
        let container = json!({
            "action": "start", "command": "echo hi", "label": "Hi", "executionMode": "container"
        });
        assert!(code
            .execute(container)
            .await
            .error
            .unwrap()
            .contains("cannot run in a container"));
        assert!(programs.manager.list("thread").is_empty());

        let ended = code
            .execute(
                json!({ "action": "start", "command": "echo oops; exit 3", "label": "Preview" }),
            )
            .await;
        let error = ended.error.unwrap();
        assert!(
            error.contains("exit code 3") && error.contains("oops"),
            "{error}"
        );

        let stopped = ShellTool::new()
            .stopped_by(Arc::new(AtomicBool::new(true)))
            .with_programs(programs.manager.clone(), "thread".into())
            .execute(json!({ "action": "start", "command": "echo hi", "label": "Hi" }))
            .await;
        assert!(stopped.error.unwrap().contains("nothing was started"));
    }

    #[test]
    fn secret_shaped_names_are_withheld_and_working_names_are_not() {
        for name in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_ACCESS_KEY_ID",
            "GITHUB_TOKEN",
            "NPM_TOKEN",
            "PGPASSWORD",
            "STRIPE_PRIVATE_KEY",
            "SOME_CREDENTIALS",
        ] {
            assert!(is_secret_env_name(name), "{name} should be withheld");
        }
        for name in [
            "PATH",
            "HOME",
            "LANG",
            "CARGO_HOME",
            "NODE_ENV",
            // A bare AUTH fragment would take these two, and a coding run
            // needs both: one to commit, one to push over SSH.
            "GIT_AUTHOR_NAME",
            "SSH_AUTH_SOCK",
        ] {
            assert!(!is_secret_env_name(name), "{name} must survive");
        }
    }

    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn runtime_info_reports_host_shell_without_running_supplied_command() {
        let result = ShellTool::new()
            .execute(json!({
                "action": "runtime_info", "command": "a-command-that-must-not-be-executed-8675309"
            }))
            .await;
        assert!(result.success, "{:?}", result.error);
        let output = result.output.as_deref().unwrap_or_default();
        if cfg!(windows) {
            let info: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(info["shell"], "Windows PowerShell");
            assert_eq!(info["profilesLoaded"], false);
            assert!(!info["version"].as_str().unwrap_or_default().is_empty());
            assert!(!info["executable"].as_str().unwrap_or_default().is_empty());
        } else {
            assert!(output.contains("shell=sh"));
            assert!(output.contains("syntax=POSIX sh"));
        }
    }

    /// On Unix the probe returns a constant, so the description states the
    /// shell facts itself and stops ordering a probe; Windows keeps it.
    #[test]
    fn the_description_states_the_unix_shell_instead_of_ordering_a_probe() {
        let description = ShellTool::new().description().to_string();
        assert!(
            description.contains("POSIX `sh`, not Bash"),
            "{description}"
        );
        assert!(
            description.contains("do not call it first"),
            "{description}"
        );
        assert!(
            description.contains("On Windows, call action=runtime_info"),
            "{description}"
        );
        assert!(
            !description.contains("check before using shell-specific syntax"),
            "{description}"
        );
        // The process-group kill is Unix-only (`kill_process_group` is a
        // no-op elsewhere), so the timeout promise names `sh`.
        assert!(
            description.contains("On timeout under `sh`, everything the command started"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn unknown_shell_action_does_not_execute_command() {
        let result = ShellTool::new()
            .execute(json!({"action":"unknown","command":"echo must-not-run"}))
            .await;
        assert!(!result.success);
        assert!(result.output.is_none());
    }

    #[test]
    fn timeout_defaults_to_the_tool_default_when_unset() {
        assert_eq!(
            resolve_shell_timeout_secs(&json!({ "command": "ls" }), DEFAULT_SHELL_TIMEOUT_SECONDS),
            120
        );
    }

    #[test]
    fn an_explicit_timeout_is_honoured() {
        assert_eq!(
            resolve_shell_timeout_secs(
                &json!({ "timeout_seconds": 300 }),
                DEFAULT_SHELL_TIMEOUT_SECONDS
            ),
            300
        );
        // A fractional request rounds UP: rounding down would hand back a
        // zero-second timeout that kills the command before it starts.
        assert_eq!(
            resolve_shell_timeout_secs(
                &json!({ "timeout_seconds": 0.4 }),
                DEFAULT_SHELL_TIMEOUT_SECONDS
            ),
            1
        );
    }

    #[test]
    fn an_over_cap_timeout_clamps_to_the_maximum() {
        assert_eq!(
            resolve_shell_timeout_secs(
                &json!({ "timeout_seconds": 5_000 }),
                DEFAULT_SHELL_TIMEOUT_SECONDS
            ),
            MAX_SHELL_TIMEOUT_SECONDS
        );
        // A float past u64 saturates rather than wrapping; the clamp still
        // catches it.
        assert_eq!(
            resolve_shell_timeout_secs(
                &json!({ "timeout_seconds": 1e300 }),
                DEFAULT_SHELL_TIMEOUT_SECONDS
            ),
            MAX_SHELL_TIMEOUT_SECONDS
        );
        // A default above the cap cannot smuggle a longer run through either.
        assert_eq!(
            resolve_shell_timeout_secs(&json!({}), 9_000),
            MAX_SHELL_TIMEOUT_SECONDS
        );
    }

    #[test]
    fn timeout_aliases_are_accepted() {
        assert_eq!(
            resolve_shell_timeout_secs(&json!({ "timeout": 45 }), DEFAULT_SHELL_TIMEOUT_SECONDS),
            45
        );
        assert_eq!(
            resolve_shell_timeout_secs(
                &json!({ "timeoutSeconds": 30 }),
                DEFAULT_SHELL_TIMEOUT_SECONDS
            ),
            30
        );
    }

    #[test]
    fn malformed_timeouts_fall_back_to_the_default() {
        for value in [json!(0), json!(-5), json!("30"), json!(null)] {
            assert_eq!(
                resolve_shell_timeout_secs(
                    &json!({ "timeout_seconds": value }),
                    DEFAULT_SHELL_TIMEOUT_SECONDS
                ),
                DEFAULT_SHELL_TIMEOUT_SECONDS,
                "malformed timeout {value} should fall back"
            );
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn failed_commands_report_partial_effects_and_keep_the_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let result = ShellTool::new()
            .execute(json!({
                "cwd":dir.path(), "command":"printf done > partial.txt; exit 7"
            }))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap();
        assert!(
            error.contains("Command exited with code 7.")
                && error.contains("does not roll back effects")
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("partial.txt")).unwrap(),
            "done"
        );
    }

    #[test]
    fn the_timeout_message_names_the_limit_and_how_to_raise_it() {
        let message = timeout_message(7, "", "boom");
        assert!(message.contains("after 7s"), "{message}");
        assert!(message.contains("does not roll back effects"), "{message}");
        assert!(message.contains("timeout_seconds"), "{message}");
        assert!(message.contains("600"), "{message}");
        assert!(message.contains("boom"), "{message}");
        assert!(message.contains("Output captured"), "{message}");
    }

    /// A kill that captured nothing must not promise captured output.
    #[test]
    fn a_timeout_that_captured_nothing_says_so() {
        let message = timeout_message(7, " \n", "");
        assert!(!message.contains("Output captured"), "{message}");
        assert!(message.contains("Nothing was captured"), "{message}");
        assert!(timeout_message(7, "partial", "").contains("Output captured"));
    }

    /// Python block-buffers stdout on a pipe; the shell child runs with
    /// PYTHONUNBUFFERED so a timed-out script keeps what it printed.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn the_shell_child_runs_python_unbuffered() {
        let result = ShellTool::new()
            .execute(json!({ "command": "printf %s \"$PYTHONUNBUFFERED\"" }))
            .await;
        assert!(result.success, "{:?}", result.error);
        assert_eq!(result.output.as_deref(), Some("1"));
    }

    /// `sh -c` syntax; the Windows shell path is `powershell -Command` and
    /// is not exercised here.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_short_command_returns_stdout_and_stderr() {
        let tool = ShellTool::new();
        let result = tool
            .execute(json!({ "command": "echo on-stdout; echo on-stderr 1>&2" }))
            .await;
        assert!(result.success, "expected success, got {:?}", result.error);
        let output = result.output.unwrap_or_default();
        assert!(output.contains("on-stdout"), "{output}");
        assert!(output.contains("on-stderr"), "{output}");
    }

    /// The scrub is the whole point of the Code profile's shell: prove a
    /// planted credential is invisible to the child, and that the same tool
    /// without the flag still passes it through, so Work mode is untouched.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn the_code_profile_shell_withholds_secret_shaped_variables() {
        // A name no other test reads, because this mutates process state.
        const PLANTED: &str = "GLASSWORK_TEST_FAKE_API_KEY";
        std::env::set_var(PLANTED, "super-secret-value");

        let scrubbed = ShellTool::new()
            .with_secret_env_scrub(true)
            .execute(json!({ "command": "env" }))
            .await;
        assert!(scrubbed.success, "{:?}", scrubbed.error);
        let scrubbed_output = scrubbed.output.unwrap_or_default();
        assert!(
            !scrubbed_output.contains("super-secret-value"),
            "the child saw a credential it should never have inherited"
        );
        // The variables a build actually needs survive the same pass.
        assert!(scrubbed_output.contains("PATH="), "PATH must survive");

        let inherited = ShellTool::new().execute(json!({ "command": "env" })).await;
        assert!(inherited.success, "{:?}", inherited.error);
        assert!(
            inherited
                .output
                .unwrap_or_default()
                .contains("super-secret-value"),
            "Work mode's shell must keep inheriting the environment"
        );

        std::env::remove_var(PLANTED);
    }

    /// The defect this rewrite exists to fix: `Command::output()` buffered
    /// everything behind one future, so a timeout threw away the output the
    /// command had already produced.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_timeout_keeps_the_output_produced_before_the_kill() {
        let tool = ShellTool::new();
        let result = tool
            .execute(json!({
                "command": "echo produced-before-the-kill; echo stderr-before-the-kill 1>&2; sleep 30",
                "timeout_seconds": 1
            }))
            .await;
        assert!(!result.success, "expected the timeout to fail the call");
        let error = result.error.unwrap_or_default();
        assert!(error.contains("after 1s"), "{error}");
        assert!(error.contains("timeout_seconds"), "{error}");
        assert!(error.contains("stderr-before-the-kill"), "{error}");
        assert!(
            result
                .output
                .unwrap_or_default()
                .contains("produced-before-the-kill"),
            "partial stdout must survive the kill"
        );
    }

    /// Poll until `pid` no longer exists, for at most `within`. A killed
    /// grandchild is reparented to init and reaped there, which takes a
    /// moment; signal 0 checks existence without delivering anything.
    #[cfg(not(target_os = "windows"))]
    async fn process_gone_within(pid: i32, within: Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        loop {
            // SAFETY: kill(2) with signal 0 sends nothing and reads no memory.
            if unsafe { libc::kill(pid, 0) } != 0 {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Run `command` (which writes a backgrounded child's pid to the
    /// `{pidfile}` placeholder) and report whether that child died with the
    /// call. A survivor is killed here so a red run leaks nothing.
    #[cfg(not(target_os = "windows"))]
    async fn background_child_dies_with_the_call(command: &str, timeout_seconds: u64) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let command = command.replace("{pidfile}", &format!("'{}'", pidfile.display()));
        ShellTool::new()
            .execute(json!({ "command": command, "timeout_seconds": timeout_seconds }))
            .await;
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("the command wrote its child's pid")
            .trim()
            .parse()
            .unwrap();
        let gone = process_gone_within(pid, Duration::from_secs(5)).await;
        if !gone {
            // SAFETY: as above; SIGKILL to the pid this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        gone
    }

    /// A timeout kills the whole process group, not just `sh`: the
    /// backgrounded `sleep 60` would otherwise hold its CPU, files and
    /// locks (a timed-out `cargo test` keeps the target-dir lock the retry
    /// needs). Without the group kill this goes red.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_timeout_kills_what_the_command_started_in_the_background() {
        assert!(
            background_child_dies_with_the_call("sleep 60 & echo $! > {pidfile}; sleep 30", 1)
                .await,
            "the backgrounded child outlived the timed-out call"
        );
    }

    /// Stop reaches the command's process group and the call does not finish
    /// until both the shell and a background child are gone. Storing the flag
    /// twice models repeated Stop and proves that it is idempotent.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn stop_kills_and_reaps_the_run_owned_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let cancel = Arc::new(AtomicBool::new(false));
        let tool = ShellTool::new().stopped_by(cancel.clone());
        let command = format!("sleep 60 & echo $! > '{}'; wait", pidfile.display());
        let task = tokio::spawn(async move {
            tool.execute(json!({ "command": command, "timeout_seconds": 30 }))
                .await
        });

        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(contents) = std::fs::read_to_string(&pidfile) {
                    if let Ok(pid) = contents.trim().parse::<i32>() {
                        break pid;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the command published its child pid");

        cancel.store(true, Ordering::Release);
        cancel.store(true, Ordering::Release);
        let result = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("cancelled shell call returned")
            .expect("shell task joined");
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("cancelled by user")),
            "{:?}",
            result.error
        );
        assert!(
            process_gone_within(pid, Duration::from_secs(5)).await,
            "the run-owned background child survived Stop"
        );
    }

    /// A Stop that arrives after the process was reaped cannot rewrite the
    /// already-observed successful result.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn normal_completion_wins_a_late_stop() {
        let cancel = Arc::new(AtomicBool::new(false));
        let result = ShellTool::new()
            .stopped_by(cancel.clone())
            .execute(json!({ "command": "printf completed" }))
            .await;
        cancel.store(true, Ordering::Release);
        assert!(result.success, "{:?}", result.error);
        assert_eq!(result.output.as_deref(), Some("completed"));
    }

    /// A relative cwd runs from the project directory; a cwd that is not a
    /// directory is refused before anything runs, instead of quietly running
    /// the command in the project directory.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_relative_cwd_joins_the_project_and_a_missing_one_is_refused() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join("sub")).unwrap();
        let tool = ShellTool::with_cwd(Some(project.path().to_string_lossy().into_owned()));

        let ran = tool
            .execute(json!({ "command": "touch marker", "cwd": "sub" }))
            .await;
        assert!(ran.success, "{:?}", ran.error);
        assert!(project.path().join("sub").join("marker").exists());

        let refused = tool
            .execute(json!({ "command": "touch must-not-run", "cwd": "missing" }))
            .await;
        assert!(!refused.success);
        let error = refused.error.unwrap_or_default();
        assert!(
            error.contains("cwd `missing` is not an existing directory"),
            "{error}"
        );
        assert!(!project.path().join("must-not-run").exists());
    }

    /// A failing command still reports its exit code and keeps its stdout.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_failing_command_reports_its_exit_code() {
        let tool = ShellTool::new();
        let result = tool
            .execute(json!({ "command": "echo partial; exit 3" }))
            .await;
        assert!(!result.success);
        assert!(result
            .error
            .unwrap_or_default()
            .contains("exited with code 3"));
        assert!(result.output.unwrap_or_default().contains("partial"));
    }

    /// A command a signal ended did run: the result names the signal, not
    /// an "unknown" exit code.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_killed_by_a_signal_names_the_signal() {
        let tool = ShellTool::new();
        let result = tool
            .execute(json!({ "command": "echo partial; kill -9 $$" }))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(
            error.starts_with("Command was killed by signal 9."),
            "{error}"
        );
        assert!(result.output.unwrap_or_default().contains("partial"));
    }

    /// A chatty stderr must not deadlock the child: both pipes are drained
    /// by their own concurrently-running tasks, so neither can fill.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_chatty_stderr_does_not_deadlock_the_child() {
        let tool = ShellTool::new();
        let result = tool
            .execute(json!({
                // ~325KB on stderr — far past any pipe buffer — with nothing
                // on stdout until the very end. Under the old single-future
                // read this is the shape that wedges: the child blocks
                // writing stderr while the reader waits on stdout.
                "command": "i=0; while [ $i -lt 5000 ]; do echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1>&2; i=$((i+1)); done; echo done-on-stdout"
            }))
            .await;
        assert!(result.success, "expected success, got {:?}", result.error);
        assert!(result.output.unwrap_or_default().contains("done-on-stdout"));
    }
}
