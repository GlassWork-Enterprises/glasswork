//! # Python tool — sandboxed Python 3 interpreter for the agent
//!
//! One of the tools in the minimalist core. The model writes Python, it
//! runs in the per-task workspace, and stdout is
//! returned. The `glasswork_stdlib.py` module is exposed via `PYTHONPATH`
//! so the agent can `from glasswork import assert_balanced, cite,
//! extract_pdf_table` for financial reconciliation, citation tracking,
//! and PDF table extraction without re-implementing them from scratch.
//!
//! This tool is the single biggest unlock for the canonical Excel + PDF
//! financial-reconciliation-style tasks. With it, the agent can use the
//! Python data-science ecosystem when the user's environment provides it.
//!
//! ## Trust model
//!
//! The Python subprocess inherits the same trust as the bash tool — it
//! runs as the host user, sees the same filesystem, can make network
//! requests. The per-task workspace directory is the process cwd, not a
//! boundary.
//!
//! Be precise about what applies, because an earlier version of this
//! comment claimed protection that was never wired. The intent carries the
//! script's source (`ToolResourceIntent::PythonScript`), and the gate
//! refuses, in every permission mode, a script whose string literals name a
//! protected location (`~/.ssh`, `.env`, a `.pem` file) or whose text names
//! a credential store (`security::sandbox::FileSandbox::protected_reference`).
//! That judges the TEXT: a script that builds a path at run time, or runs a
//! program that opens its own credentials, still reaches them. The shell
//! denylist is keyed to the literal tool name `shell`, so a subprocess this
//! script starts skips it. Trust policy is Auto, so calls do not prompt.
//!
//! One targeted exception is enforced rather than merely instructed: a
//! script that writes to a file backing a live spreadsheet model is
//! refused, because IronCalc plus the operation ledger is the only
//! authority for an open workbook (see `live_spreadsheet_model_write`).
//!
//! A future commit may add a stronger sandbox (chroot / container) when
//! GlassWork runs in less-trusted environments.

#![allow(dead_code)]

use super::shell_tools::{captured_text, drain_pipe, finish_reader, wait_for_cancellation};
use super::tools::{Tool, ToolIntent, ToolResourceIntent, ToolResult};
use super::types::ToolCategory;
use crate::background_process::tokio_command;
use async_trait::async_trait;
use parking_lot::Mutex;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const DEFAULT_TIMEOUT_SECONDS: u64 = 60;
const PYTHON_BINARY: &str = "python3";
const PYTHON_FALLBACK_BINARY: &str = "python";
const RUNTIME_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const RUNTIME_PROBE: &str = r#"import sys, json, importlib.util
modules = json.loads(sys.argv[1])
print(json.dumps({"executable": sys.executable, "version": list(sys.version_info[:3]), "platform": sys.platform, "modules": {name: importlib.util.find_spec(name) is not None for name in modules}}))
"#;
const GLASSWORK_STDLIB_SOURCE: &str = include_str!("glasswork_stdlib.py");

#[derive(Debug)]
struct PythonCandidate {
    program: String,
    args: Vec<String>,
}

fn interpreter_candidates(explicit: Option<&str>) -> Vec<PythonCandidate> {
    if let Some(program) = explicit {
        return vec![PythonCandidate {
            program: program.to_owned(),
            args: Vec::new(),
        }];
    }
    let mut candidates = vec![
        PythonCandidate {
            program: PYTHON_BINARY.to_owned(),
            args: Vec::new(),
        },
        PythonCandidate {
            program: PYTHON_FALLBACK_BINARY.to_owned(),
            args: Vec::new(),
        },
    ];
    if cfg!(windows) {
        candidates.push(PythonCandidate {
            program: "py".to_owned(),
            args: vec!["-3".to_owned()],
        });
    }
    candidates
}

fn requested_modules(input: &serde_json::Value) -> Result<Vec<String>, String> {
    let Some(value) = input.get("modules") else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or("modules must be an array of import names")?;
    if values.len() > 16 {
        return Err("At most 16 module names may be checked".to_owned());
    }
    values
        .iter()
        .map(|value| {
            let name = value.as_str().ok_or("Module names must be strings")?;
            if name.is_empty()
                || name.len() > 128
                || !name.bytes().enumerate().all(|(i, c)| {
                    c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
            {
                return Err(
                    "Use top-level Python import names such as pypdf or openpyxl".to_owned(),
                );
            }
            Ok(name.to_owned())
        })
        .collect()
}

/// Probe candidates before running user code. A Windows Store alias can spawn
/// successfully and exit 9009; retrying the user's script itself could duplicate
/// side effects. Only this read-only probe is eligible for candidate fallback.
async fn resolve_interpreter(
    candidates: &[PythonCandidate],
    modules: &[String],
    workspace: &std::path::Path,
) -> Result<serde_json::Value, String> {
    let mut failures = Vec::new();
    for candidate in candidates {
        let mut command = tokio_command(&candidate.program);
        // The probe imports the user's modules, so it gets the script's
        // environment, not the app's.
        crate::background_process::scrub_secret_env(&mut command);
        command
            .args(&candidate.args)
            .arg("-I")
            .arg("-c")
            .arg(RUNTIME_PROBE)
            .arg(serde_json::to_string(modules).map_err(|e| e.to_string())?)
            .current_dir(workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let failure = match tokio::time::timeout(RUNTIME_PROBE_TIMEOUT, command.output()).await {
            Ok(Ok(output)) if output.status.success() => {
                match serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    Ok(mut info)
                        if info["version"][0].as_u64() == Some(3)
                            && info["executable"]
                                .as_str()
                                .is_some_and(|path| !path.is_empty()) =>
                    {
                        info["ready"] = serde_json::json!(true);
                        info["moduleCheck"] =
                            serde_json::json!("isolated interpreter paths only; user-site, PYTHONPATH and working-directory modules are excluded; imports have not been executed");
                        return Ok(info);
                    }
                    _ => "did not return a valid Python 3 runtime descriptor".to_owned(),
                }
            }
            Ok(Ok(output)) => format!("runtime probe exited with {}", output.status),
            Ok(Err(error)) => format!("could not start: {error}"),
            Err(_) => "runtime probe timed out after 5s".to_owned(),
        };
        failures.push(format!("{}: {failure}", candidate.program));
    }
    Err(format!("No usable Python 3 interpreter was found among the tested candidates. {}. Supply an installed executable with interpreter, or use GlassWork's native document and spreadsheet tools. No user script was executed.", failures.join("; ")))
}

/// The Python tool. Built with the workspace it will run scripts in; can
/// optionally point at a directory containing `glasswork_stdlib.py` so the
/// agent can `from glasswork import ...`.
pub struct PythonTool {
    /// Per-task workspace; scripts run with this as their working directory.
    workspace: PathBuf,
    /// Default timeout per script. Override per-call via `timeout_seconds`
    /// in the tool input.
    default_timeout: Duration,
    /// Directory containing `glasswork_stdlib.py`. When set, the directory
    /// is prepended to `PYTHONPATH` so `from glasswork import ...` works.
    /// When `None`, the agent loses access to the stdlib but the tool still
    /// runs plain Python scripts.
    stdlib_dir: Option<PathBuf>,
    /// Explicit interpreter override. When `None`, `python3` is tried first
    /// and then `python` (Windows installs typically ship only `python.exe`).
    python_binary: Option<String>,
    /// The run's Stop flag. Set, the script's process group is killed and
    /// reaped, as `shell`'s is.
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl PythonTool {
    pub fn new(workspace: PathBuf) -> Self {
        Self {
            workspace,
            default_timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECONDS),
            stdlib_dir: None,
            python_binary: None,
            cancel_flag: None,
        }
    }

    pub fn stopped_by(mut self, cancel_flag: Arc<AtomicBool>) -> Self {
        self.cancel_flag = Some(cancel_flag);
        self
    }

    pub fn with_stdlib_dir(mut self, dir: PathBuf) -> Self {
        self.stdlib_dir = Some(dir);
        self
    }

    pub fn with_bundled_stdlib(mut self) -> Self {
        self.stdlib_dir = Some(bundled_stdlib_dir());
        self
    }

    pub fn with_default_timeout(mut self, t: Duration) -> Self {
        self.default_timeout = t;
        self
    }

    pub fn with_python_binary(mut self, bin: impl Into<String>) -> Self {
        self.python_binary = Some(bin.into());
        self
    }
}

#[async_trait]
impl Tool for PythonTool {
    fn name(&self) -> &str {
        "python"
    }

    fn description(&self) -> &str {
        "Run a Python 3 script with the run's working directory as cwd. Each call \
         is a fresh interpreter and only files persist: put helpers, or a script \
         you will re-run, in a .py file there and import or run it. Each call finds \
         a working interpreter itself (python3, then python, then the Windows py \
         launcher) and fails without running your script if none works, so do not \
         probe first. Use action=runtime_info with modules to check optional \
         third-party packages; it searches isolated paths only (no user-site, \
         PYTHONPATH or working directory). Pass interpreter for a specific \
         installed executable. A failed user script is never retried on another \
         interpreter. stdout is returned as the \
         tool result; stderr is appended on error. Default timeout 60 \
         seconds. Use inspect for PDF and PPTX extraction, open_docx for DOCX, \
         inspect for workbook reads, and spreadsheet_edit for workbook writes; those native tools are available and \
         preserve GlassWork's model, citations, formatting, and audit trail. \
         Use Python for numerical reconciliation or transformations after \
         source data is extracted. Third-party packages such as pdfplumber \
         and openpyxl are not guaranteed to be installed."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["run", "runtime_info"], "description": "Defaults to run. runtime_info probes availability without executing code." },
                "interpreter": { "type": "string", "description": "Optional installed Python executable path; pass a path, not a shell command. No fallback when explicitly selected." },
                "modules": { "type": "array", "maxItems": 16, "items": { "type": "string" }, "description": "Optional top-level import names to check with runtime_info. Discovery does not guarantee a successful import." },
                "code": {
                    "type": "string",
                    "description": "Python 3 source to execute."
                },
                "stdin": {
                    "type": "string",
                    "description": "Optional text to pipe in on stdin."
                },
                "timeout_seconds": {
                    "type": "number",
                    "description": "Optional override of the default 60s timeout. Cap is 600s."
                }
            },
            "required": []
        })
    }

    fn category(&self) -> ToolCategory {
        // Write — the script can create / modify files in the workspace.
        // Nothing escalates it: the bash denylist never sees a subprocess
        // this script starts.
        ToolCategory::Write
    }

    fn executes_arbitrary_code(&self) -> bool {
        true
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        let code = input.get("code").and_then(|v| v.as_str()).unwrap_or("");
        ToolIntent::new(self.category())
            .with_resource(ToolResourceIntent::PythonScript(code.to_string()))
    }

    fn side_effects(&self) -> &str {
        "Executes Python as the host user with the task workspace as cwd. \
         Scripts can access other files, install packages, use the network, \
         and launch subprocesses; those subprocesses do not pass through \
         the shell tool's command gate. runtime_info only probes the interpreter."
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let action = input
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("run");
        if !matches!(action, "run" | "runtime_info") {
            return ToolResult::error("Unknown Python action; use run or runtime_info");
        }
        if action == "run" && input.get("code").and_then(|v| v.as_str()).is_none() {
            return ToolResult::error("missing required parameter 'code'");
        }
        let modules = match requested_modules(&input) {
            Ok(modules) => modules,
            Err(error) => return ToolResult::error(error),
        };
        let explicit = input
            .get("interpreter")
            .and_then(|v| v.as_str())
            .or(self.python_binary.as_deref());
        if explicit.is_some_and(|path| path.trim().is_empty()) {
            return ToolResult::error("interpreter must name an installed executable");
        }
        let runtime =
            match resolve_interpreter(&interpreter_candidates(explicit), &modules, &self.workspace)
                .await
            {
                Ok(runtime) => runtime,
                Err(error) => return ToolResult::error(error),
            };
        if action == "runtime_info" {
            return ToolResult::ok(runtime.to_string());
        }
        let code = match input.get("code").and_then(|v| v.as_str()) {
            Some(c) => c.to_string(),
            None => {
                return ToolResult::error("missing required parameter 'code'");
            }
        };
        let stdin_data = input
            .get("stdin")
            .and_then(|v| v.as_str())
            .map(String::from);
        let timeout = input
            .get("timeout_seconds")
            .and_then(|v| v.as_f64())
            .filter(|s| *s > 0.0)
            .map(|s| Duration::from_secs_f64(s.min(600.0)))
            .unwrap_or(self.default_timeout);

        if let Some(blocked) = live_spreadsheet_model_write(&code) {
            return ToolResult::error(format!(
                "Refusing to run: this script writes to '{blocked}', which backs a spreadsheet \
                     model GlassWork has open. IronCalc plus the operation ledger is the only \
                     authority for that workbook — a direct write is invisible to undo, \
                     provenance, and recalculation, and the next export would overwrite it. \
                     Use spreadsheet_edit operations to change cells, or write your output to a \
                     different path."
            ));
        }

        let stdlib_dir = match self.stdlib_dir.as_deref() {
            Some(dir) => match ensure_glasswork_stdlib(dir) {
                Ok(()) => Some(dir),
                Err(error) => return ToolResult::error(error),
            },
            None => None,
        };

        match run_python(
            runtime["executable"]
                .as_str()
                .expect("validated runtime executable"),
            &code,
            stdin_data.as_deref(),
            &self.workspace,
            stdlib_dir,
            timeout,
            self.cancel_flag.clone(),
        )
        .await
        {
            Ok(result) => result,
            Err(error) => ToolResult::error(error),
        }
    }
}

fn ensure_glasswork_stdlib(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| {
        format!(
            "failed to create Python stdlib dir {}: {error}",
            dir.display()
        )
    })?;
    let target = dir.join("glasswork.py");
    let should_write = std::fs::read_to_string(&target)
        .map(|existing| existing != GLASSWORK_STDLIB_SOURCE)
        .unwrap_or(true);
    if should_write {
        std::fs::write(&target, GLASSWORK_STDLIB_SOURCE)
            .map_err(|error| format!("failed to write {}: {error}", target.display()))?;
    }
    Ok(())
}

/// App-owned cache for the embedded helper module. The helper is GlassWork
/// runtime state, not a user artifact, so it must never appear in a project.
fn bundled_stdlib_dir() -> PathBuf {
    std::env::temp_dir().join("glasswork").join("python-stdlib")
}

/// Spawn `<python_binary> -c <code>`, optionally pipe `stdin`, enforce
/// `timeout`, and return the result. Interpreter selection has already
/// completed: never retry this user script on another candidate.
///
/// The child gets what `shell`'s child gets: no secret-shaped environment
/// variables (the agent picks the script, so `print(os.environ)` would hand
/// a launch-environment key to the model), a process group of its own, and
/// a kill that reaches the group on Stop or timeout, with whatever it
/// printed before the kill kept.
async fn run_python(
    python_binary: &str,
    code: &str,
    stdin_data: Option<&str>,
    workspace: &std::path::Path,
    stdlib_dir: Option<&std::path::Path>,
    timeout: Duration,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<ToolResult, String> {
    let mut cmd = tokio_command(python_binary);
    crate::background_process::scrub_secret_env(&mut cmd);
    cmd.arg("-c")
        .arg(code)
        .current_dir(workspace)
        // Unbuffered, so a script killed at Stop or the timeout keeps what
        // it printed.
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Prepend the stdlib directory to PYTHONPATH so `from glasswork
    // import ...` resolves. Preserve any existing PYTHONPATH from the
    // host so the user's pip-installed packages still work.
    if let Some(dir) = stdlib_dir {
        let mut paths = vec![dir.to_path_buf()];
        if let Some(existing) = std::env::var_os("PYTHONPATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        let combined = std::env::join_paths(paths)
            .map_err(|error| format!("failed to construct PYTHONPATH: {error}"))?;
        cmd.env("PYTHONPATH", combined);
    }

    // kill_on_drop reaches the interpreter alone; the process group lets a
    // Stop or timeout reach what the script started.
    cmd.kill_on_drop(true);
    crate::background_process::own_process_group(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Err(format!("failed to spawn {python_binary}: {e}"));
        }
    };

    // One draining task per pipe, as `shell` does: output survives a kill,
    // and a full stderr pipe cannot deadlock a wait on stdout.
    let stdout_buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stdout_reader = child
        .stdout
        .take()
        .map(|pipe| tokio::spawn(drain_pipe(pipe, Arc::clone(&stdout_buffer))));
    let stderr_reader = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(drain_pipe(pipe, Arc::clone(&stderr_buffer))));

    // Stdin is fed beside the wait, never before it: a script that does not
    // read its input must not hold the tool past the timeout or a Stop, and
    // one that exits early keeps its traceback (the write error is the
    // script's exit, which the status below reports). The pipe closes when
    // the write ends, so a script reading to EOF never blocks.
    if let Some(mut stdin) = child.stdin.take() {
        let data = stdin_data.unwrap_or_default().to_owned();
        tokio::spawn(async move {
            let _ = stdin.write_all(data.as_bytes()).await;
        });
    }

    // A normal exit wins a simultaneous Stop.
    let waited = tokio::select! {
        biased;
        status = child.wait() => Some(status),
        _ = wait_for_cancellation(cancel_flag.clone()), if cancel_flag.is_some() => None,
        _ = tokio::time::sleep(timeout) => None,
    };
    let status = match waited {
        Some(Ok(status)) => status,
        Some(Err(e)) => {
            return Ok(ToolResult::error(format!(
                "python wait failed: {e}. {}",
                super::tools::PROCESS_FAILURE_RECOVERY
            )));
        }
        None => {
            // The child is unreaped, so its pid (the group id) is still its
            // own. Kill the group, then reap the interpreter so the readers
            // see EOF.
            if let Some(pid) = child.id() {
                crate::background_process::kill_process_group(pid);
            }
            let _ = child.kill().await;
            tokio::join!(finish_reader(stdout_reader), finish_reader(stderr_reader));
            let stdout = captured_text(&stdout_buffer);
            let stderr = captured_text(&stderr_buffer);
            let stopped = cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire));
            let mut message = if stopped {
                "python script cancelled by user; its process group was killed and reaped.                  Files or external state may have changed before cancellation. Do not retry                  a user-cancelled script without renewed instruction."
                    .to_string()
            } else {
                format!(
                    "python script exceeded timeout of {}s. Narrow the script or increase timeout_seconds within its schema limit. {}",
                    timeout.as_secs_f64(),
                    super::tools::PROCESS_FAILURE_RECOVERY
                )
            };
            if !stderr.trim().is_empty() {
                message.push_str("\nPartial stderr before the kill:\n");
                message.push_str(&stderr);
            }
            return Ok(ToolResult::error(message).with_output(stdout));
        }
    };
    tokio::join!(finish_reader(stdout_reader), finish_reader(stderr_reader));
    let output = std::process::Output {
        status,
        stdout: std::mem::take(&mut *stdout_buffer.lock()),
        stderr: std::mem::take(&mut *stderr_buffer.lock()),
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if output.status.success() {
        Ok(ToolResult::ok(if stderr.is_empty() {
            stdout
        } else {
            // Surface stderr even on success — many scripts log warnings.
            format!("{stdout}\n[stderr]\n{stderr}")
        }))
    } else {
        Ok(ToolResult::error(format!(
            "python exited with {}. {}\nstderr:\n{stderr}",
            output
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "<signal>".to_string()),
            super::tools::PROCESS_FAILURE_RECOVERY
        ))
        .with_output(stdout))
    }
}

/// Extract the quoted path literals a script opens for writing.
///
/// Deliberately a syntactic scan, not a sandbox: Python can always build a
/// path the scanner cannot see. It catches the realistic case — a model
/// reaching for `openpyxl`/`pandas` on the workbook GlassWork already has
/// open — and turns a prompt-level rule into an enforced refusal. Real
/// isolation, if it is ever needed, belongs in a sandboxed runtime, not here.
fn write_path_literals(code: &str) -> Vec<String> {
    // Writer call shapes worth catching, all of which take the destination
    // as their first positional argument.
    const WRITE_CALLS: [&str; 8] = [
        "to_excel(",
        "save(",
        "to_csv(",
        "write(",
        "writer(",
        "ExcelWriter(",
        "to_json(",
        "to_parquet(",
    ];
    let mut paths = Vec::new();
    for call in WRITE_CALLS {
        let mut from = 0usize;
        while let Some(found) = code[from..].find(call) {
            let after = from + found + call.len();
            from = after;
            let rest = &code[after..];
            // First quoted literal inside the call's argument list.
            let Some(quote_at) = rest.find(['\'', '"']) else {
                continue;
            };
            // Only look inside this call, not the rest of the file.
            if rest[..quote_at].contains(')') || rest[..quote_at].contains('\n') {
                continue;
            }
            let quote = rest.as_bytes()[quote_at] as char;
            let literal_start = quote_at + 1;
            let Some(literal_len) = rest[literal_start..].find(quote) else {
                continue;
            };
            let literal = &rest[literal_start..literal_start + literal_len];
            if !literal.is_empty() {
                paths.push(literal.to_string());
            }
        }
    }
    // `open(path, "w")` — the destination is the first argument and the mode
    // is a later one, so match the pair rather than the call name alone.
    let mut from = 0usize;
    while let Some(found) = code[from..].find("open(") {
        let after = from + found + "open(".len();
        from = after;
        let rest = &code[after..];
        let Some(close) = rest.find(')') else {
            continue;
        };
        let args = &rest[..close];
        let writes = args.contains("\"w")
            || args.contains("'w")
            || args.contains("\"a")
            || args.contains("'a");
        if !writes {
            continue;
        }
        let Some(quote_at) = args.find(['\'', '"']) else {
            continue;
        };
        let quote = args.as_bytes()[quote_at] as char;
        let literal_start = quote_at + 1;
        if let Some(literal_len) = args[literal_start..].find(quote) {
            let literal = &args[literal_start..literal_start + literal_len];
            if !literal.is_empty() {
                paths.push(literal.to_string());
            }
        }
    }
    paths
}

/// The title of a live spreadsheet model this script would write over, if any.
fn live_spreadsheet_model_write(code: &str) -> Option<String> {
    for path in write_path_literals(code) {
        if let Ok(Some(title)) = crate::storage::spreadsheet_model::live_model_title_for_path(&path)
        {
            return Some(title);
        }
    }
    None
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    /// `parse_document`'s fallback and this tool's description send the
    /// model to host tools by name. They named `document_read`, which no
    /// profile registers; they must name tools every profile that ships
    /// python also ships, with an `inspect` that extracts documents.
    #[test]
    fn the_document_fallback_names_tools_every_python_profile_ships() {
        use crate::agent::config::AgentRunProfile::*;
        use crate::agent::facades::InspectMask;
        use crate::agent::tool_registry::tool_names_for_profile;
        let profiles = [Workroom, GroundedResearch, Workbench, Chat, Code];
        // A new profile stops this match compiling until it joins the list.
        for profile in profiles {
            match profile {
                Workroom | GroundedResearch | Workbench | Chat | Code => {}
            }
        }
        let fallback_tools = ["inspect", "open_docx"];
        let description = PythonTool::new(env::temp_dir()).description().to_string();
        for named in fallback_tools {
            assert!(
                GLASSWORK_STDLIB_SOURCE.contains(&format!("`{named}`")),
                "the stdlib fallback should name {named}"
            );
            assert!(
                description.contains(named),
                "the description should name {named}"
            );
        }
        assert!(!GLASSWORK_STDLIB_SOURCE.contains("document_read"));
        assert!(!description.contains("document_read"));
        let mut python_profiles = 0;
        for profile in profiles {
            let tools = tool_names_for_profile(profile);
            if !tools.contains(&"python") {
                continue;
            }
            python_profiles += 1;
            assert!(InspectMask::for_profile(profile).documents, "{profile:?}");
            for named in fallback_tools {
                assert!(
                    tools.contains(&named),
                    "{profile:?} ships python but not {named}"
                );
            }
        }
        assert!(
            python_profiles > 0,
            "no profile ships python; this lock reads nothing"
        );
    }

    /// The description says each call is a fresh interpreter and points
    /// DOCX at open_docx (inspect refuses DOCX); it advertises no stdlib
    /// helper and no chart registration, which no host code performs.
    #[test]
    fn the_description_states_statelessness_and_no_unwired_helpers() {
        let description = PythonTool::new(env::temp_dir()).description().to_string();
        assert!(description.contains("fresh interpreter"), "{description}");
        assert!(description.contains("open_docx for DOCX"), "{description}");
        // Every call resolves the interpreter itself; only a module check
        // is worth a runtime_info call.
        assert!(description.contains("do not probe first"), "{description}");
        assert!(
            !description.contains("before planning Python-dependent work"),
            "{description}"
        );
        for unwired in ["save_chart", "build_report", "chart artifact", "per-task"] {
            assert!(!description.contains(unwired), "{unwired}: {description}");
        }
    }

    #[test]
    fn write_path_scan_finds_workbook_destinations() {
        let paths = write_path_literals(
            "import pandas as pd\ndf.to_excel('/tmp/model.xlsx')\nwb.save(\"/tmp/other.xlsx\")\n",
        );
        assert!(paths.contains(&"/tmp/model.xlsx".to_string()));
        assert!(paths.contains(&"/tmp/other.xlsx".to_string()));
    }

    #[test]
    fn write_path_scan_ignores_reads() {
        // Reading the workbook is legitimate analysis and must stay allowed;
        // only write destinations are candidates for refusal.
        let paths = write_path_literals(
            "df = pd.read_excel('/tmp/model.xlsx')\nwith open('/tmp/in.csv') as fh:\n    fh.read()\n",
        );
        assert!(paths.is_empty(), "unexpected write targets: {paths:?}");
    }

    #[test]
    fn write_path_scan_catches_open_for_write_and_append() {
        let paths =
            write_path_literals("with open('/tmp/out.csv', 'w') as fh:\n    fh.write('x')\n");
        assert!(paths.contains(&"/tmp/out.csv".to_string()));
        let appended = write_path_literals("open(\"/tmp/log.txt\", \"a\")");
        assert!(appended.contains(&"/tmp/log.txt".to_string()));
    }

    /// Skip a test if `python3` isn't on PATH. Returns true if we should
    /// skip. CI generally has python3; locally too. This is a safety net
    /// for unusual environments rather than a feature.
    fn python_unavailable() -> bool {
        crate::background_process::std_command(PYTHON_BINARY)
            .arg("--version")
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
    }

    #[test]
    fn runtime_module_names_are_bounded_import_names() {
        assert_eq!(
            requested_modules(&serde_json::json!({"modules":["pypdf", "_test2"]})).unwrap(),
            vec!["pypdf", "_test2"]
        );
        for bad in [
            serde_json::json!({"modules": "math"}),
            serde_json::json!({"modules": ["a.b"]}),
            serde_json::json!({"modules": ["x; print(1)"]}),
            serde_json::json!({"modules": [""]}),
            serde_json::json!({"modules": [4]}),
        ] {
            assert!(requested_modules(&bad).is_err());
        }
    }

    #[tokio::test]
    async fn runtime_info_checks_modules_without_running_user_code() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("runtime-info");
        std::fs::write(
            ws.join("json.py"),
            "open('shadow-imported', 'w').write('bad')\nraise RuntimeError('workspace shadow')",
        )
        .unwrap();
        let result = PythonTool::new(ws.clone())
            .execute(serde_json::json!({
                "action": "runtime_info", "modules": ["math", "glasswork_missing_module_8675309"],
                "code": "open('must-not-exist', 'w').write('executed')"
            }))
            .await;
        assert!(result.success, "{:?}", result.error);
        let info: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(info["ready"], true);
        assert_eq!(info["version"][0], 3);
        assert_eq!(info["modules"]["math"], true);
        assert_eq!(info["modules"]["glasswork_missing_module_8675309"], false);
        assert!(!ws.join("must-not-exist").exists());
        assert!(!ws.join("shadow-imported").exists());
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn spawned_but_unusable_candidate_does_not_block_fallback() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("alias-fallback");
        let candidates = vec![
            PythonCandidate {
                program: PYTHON_BINARY.to_owned(),
                args: vec!["-c".to_owned(), "import sys; sys.exit(1)".to_owned()],
            },
            PythonCandidate {
                program: PYTHON_BINARY.to_owned(),
                args: Vec::new(),
            },
        ];
        let runtime = resolve_interpreter(&candidates, &[], &ws).await.unwrap();
        assert_eq!(runtime["ready"], true);
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn a_failing_user_script_executes_once() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("execute-once");
        let result = PythonTool::new(ws.clone()).execute(serde_json::json!({
            "code": "with open('attempts.txt', 'a') as f: f.write('attempt')\nraise RuntimeError('do not retry')"
        })).await;
        assert!(!result.success);
        assert_eq!(
            std::fs::read_to_string(ws.join("attempts.txt")).unwrap(),
            "attempt"
        );
        let _ = std::fs::remove_dir_all(ws);
    }

    fn temp_workspace(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "glasswork-python-test-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        ));
        std::fs::create_dir_all(&dir).expect("mkdir test workspace");
        dir
    }

    /// The agent picks the script, so `os.environ` must not hold what
    /// `shell` withholds.
    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn a_script_does_not_inherit_secret_shaped_variables() {
        if python_unavailable() {
            return;
        }
        // A name no other test reads, because this mutates process state.
        const PLANTED: &str = "GLASSWORK_PYTHON_TEST_FAKE_API_KEY";
        std::env::set_var(PLANTED, "python-secret-value");
        let ws = temp_workspace("scrub");
        let result = PythonTool::new(ws.clone())
            .execute(serde_json::json!({
                "code": "import os\nprint(sorted(os.environ.items()))"
            }))
            .await;
        std::env::remove_var(PLANTED);
        assert!(result.success, "{:?}", result.error);
        let output = result.output.unwrap_or_default();
        assert!(!output.contains("python-secret-value"), "{output}");
        assert!(output.contains("'PATH'"), "PATH must survive: {output}");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_ends_a_running_script_and_keeps_what_it_printed() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("stop");
        let cancel = Arc::new(AtomicBool::new(false));
        let tool = PythonTool::new(ws.clone()).stopped_by(cancel.clone());
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            stopper.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let result = tool
            .execute(serde_json::json!({
                "code": "import time\nprint('before-stop')\ntime.sleep(30)",
                "timeout_seconds": 60
            }))
            .await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "Stop waited {:?}",
            started.elapsed()
        );
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("cancelled by user"), "{error}");
        assert!(
            result.output.unwrap_or_default().contains("before-stop"),
            "output printed before the Stop must survive"
        );
        let _ = std::fs::remove_dir_all(ws);
    }

    /// More stdin than a pipe holds, to a script that never reads it: the
    /// write used to run before the timeout and Stop were armed, so neither
    /// could end the call.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_ends_a_script_that_never_reads_a_large_stdin() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("stop-stdin");
        let cancel = Arc::new(AtomicBool::new(false));
        let tool = PythonTool::new(ws.clone()).stopped_by(cancel.clone());
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            stopper.store(true, Ordering::Release);
        });
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            tool.execute(serde_json::json!({
                "code": "import time\ntime.sleep(30)",
                "stdin": "x".repeat(1024 * 1024),
                "timeout_seconds": 60
            })),
        )
        .await
        .expect("Stop must end a script whose stdin pipe is full");
        let error = result.error.unwrap_or_default();
        assert!(error.contains("cancelled by user"), "{error}");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn a_crash_before_reading_stdin_keeps_its_traceback() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("crash-stdin");
        let tool = PythonTool::new(ws.clone());
        let result = tool
            .execute(serde_json::json!({
                "code": "raise RuntimeError('early-crash')",
                "stdin": "x".repeat(1024 * 1024)
            }))
            .await;
        assert!(!result.success);
        let shown = format!("{:?} {:?}", result.error, result.output);
        assert!(shown.contains("early-crash"), "{shown}");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn large_stdin_reaches_a_script_that_reads_it() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("read-stdin");
        let tool = PythonTool::new(ws.clone());
        let result = tool
            .execute(serde_json::json!({
                "code": "import sys\nprint(len(sys.stdin.read()))",
                "stdin": "x".repeat(1024 * 1024)
            }))
            .await;
        assert!(result.success, "{:?}", result.error);
        assert_eq!(result.output.unwrap_or_default().trim(), "1048576");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn runs_simple_code_and_returns_stdout() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("simple");
        let tool = PythonTool::new(ws.clone());
        let result = tool
            .execute(serde_json::json!({ "code": "print(2 + 2)" }))
            .await;
        assert!(
            result.success,
            "expected success, got error: {:?}",
            result.error
        );
        assert!(result.output.as_deref().unwrap_or("").trim() == "4");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn propagates_python_runtime_errors_as_failure() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("error");
        let tool = PythonTool::new(ws.clone());
        let result = tool
            .execute(serde_json::json!({
                "code": "open('partial.txt', 'w').write('done')\nraise ValueError('test failure')"
            }))
            .await;
        assert!(!result.success, "expected failure");
        let err = result.error.unwrap_or_default();
        assert!(
            err.contains("ValueError"),
            "stderr should mention ValueError: {err}"
        );
        assert!(err.contains("test failure") && err.contains("does not roll back effects"));
        assert_eq!(
            std::fs::read_to_string(ws.join("partial.txt")).unwrap(),
            "done"
        );
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn enforces_timeout_on_long_running_scripts() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("timeout");
        let tool = PythonTool::new(ws.clone()).with_default_timeout(Duration::from_millis(500));
        let result = tool
            .execute(serde_json::json!({
                "code": "import time; time.sleep(10); print('should not reach here')"
            }))
            .await;
        assert!(!result.success);
        let err = result.error.unwrap_or_default();
        assert!(
            err.contains("timeout"),
            "error should mention timeout: {err}"
        );
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn per_call_timeout_override_takes_precedence() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("override-timeout");
        let tool = PythonTool::new(ws.clone()).with_default_timeout(Duration::from_secs(60));
        let result = tool
            .execute(serde_json::json!({
                "code": "import time; time.sleep(5)",
                "timeout_seconds": 0.3
            }))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("timeout") && error.contains("does not roll back effects"));
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn writes_files_in_the_workspace() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("write");
        let tool = PythonTool::new(ws.clone());
        let result = tool
            .execute(serde_json::json!({
                "code": "open('out.txt', 'w').write('hello from python')"
            }))
            .await;
        assert!(result.success, "got error: {:?}", result.error);
        let written = std::fs::read_to_string(ws.join("out.txt")).expect("file should exist");
        assert_eq!(written, "hello from python");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn imports_glasswork_stdlib_when_dir_configured() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("stdlib");
        // Point at the actual stdlib in the source tree.
        let stdlib_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/agent");
        assert!(
            stdlib_dir.join("glasswork_stdlib.py").exists(),
            "stdlib file must exist at expected path"
        );

        // The module file is named glasswork_stdlib.py but we want it
        // importable as `glasswork`. Symlink (or copy) into a sibling dir.
        let import_dir = ws.join("python_path");
        std::fs::create_dir_all(&import_dir).unwrap();
        std::fs::copy(
            stdlib_dir.join("glasswork_stdlib.py"),
            import_dir.join("glasswork.py"),
        )
        .expect("copy stdlib");

        let tool = PythonTool::new(ws.clone()).with_stdlib_dir(import_dir);
        let result = tool
            .execute(serde_json::json!({
                "code": "from glasswork import cite; print(cite('foo.pdf').source)"
            }))
            .await;
        assert!(result.success, "got error: {:?}", result.error);
        assert_eq!(result.output.as_deref().unwrap_or("").trim(), "foo.pdf");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn imports_bundled_glasswork_stdlib() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("bundled_stdlib");
        let tool = PythonTool::new(ws.clone()).with_bundled_stdlib();
        let result = tool
            .execute(serde_json::json!({
                "code": "from glasswork import versioned_path; print(versioned_path('deck.pptx'))"
            }))
            .await;
        assert!(result.success, "got error: {:?}", result.error);
        assert_eq!(
            result.output.as_deref().unwrap_or("").trim(),
            "deck_v02.pptx"
        );
        assert!(!ws.join(".glasswork_python").exists());
        assert!(bundled_stdlib_dir().join("glasswork.py").exists());
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn assert_balanced_from_stdlib_works_end_to_end() {
        // This is the canonical Task C verification path: the agent
        // constructs FinancialStatements and asks the stdlib to verify
        // they balance. Lock the behaviour in a test.
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("balance");
        let stdlib_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/agent");
        let import_dir = ws.join("python_path");
        std::fs::create_dir_all(&import_dir).unwrap();
        std::fs::copy(
            stdlib_dir.join("glasswork_stdlib.py"),
            import_dir.join("glasswork.py"),
        )
        .unwrap();

        let tool = PythonTool::new(ws.clone()).with_stdlib_dir(import_dir);
        // Balanced statement: positives and negatives cancel.
        let result = tool
            .execute(serde_json::json!({
                "code": "from glasswork import FinancialStatement, assert_balanced; \
                         bs = FinancialStatement('balance sheet', {'assets': 100.0, 'liabilities': -60.0, 'equity': -40.0}); \
                         assert_balanced([bs]); print('ok')"
            }))
            .await;
        assert!(result.success, "got error: {:?}", result.error);
        assert_eq!(result.output.as_deref().unwrap_or("").trim(), "ok");

        // Imbalanced statement: should raise.
        let result = tool
            .execute(serde_json::json!({
                "code": "from glasswork import FinancialStatement, assert_balanced; \
                         bs = FinancialStatement('balance sheet', {'assets': 100.0, 'liabilities': -50.0, 'equity': -40.0}); \
                         assert_balanced([bs])"
            }))
            .await;
        assert!(!result.success, "expected imbalance to fail");
        let err = result.error.unwrap_or_default();
        assert!(
            err.contains("balance"),
            "error should mention balance: {err}"
        );

        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn missing_code_parameter_returns_structured_error() {
        // Validates the parameter-checking path without needing Python to
        // be installed.
        let ws = temp_workspace("missing-param");
        let tool = PythonTool::new(ws.clone());
        let result = tool.execute(serde_json::json!({})).await;
        assert!(!result.success);
        assert!(result.error.unwrap_or_default().contains("'code'"));
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn missing_python_binary_returns_structured_error() {
        // Validates the spawn-failure path. Doesn't require python to be
        // missing — just point at a nonexistent binary.
        let ws = temp_workspace("nopython");
        let tool = PythonTool::new(ws.clone())
            .with_python_binary("/nonexistent/python_binary_that_should_not_exist");
        let result = tool
            .execute(serde_json::json!({ "code": "print(1)" }))
            .await;
        assert!(!result.success);
        let err = result.error.unwrap_or_default();
        assert!(err.contains("could not start"), "got: {err}");
        assert!(err.contains("No user script was executed"), "got: {err}");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn stdin_is_piped_to_the_script() {
        if python_unavailable() {
            return;
        }
        let ws = temp_workspace("stdin");
        let tool = PythonTool::new(ws.clone());
        let result = tool
            .execute(serde_json::json!({
                "code": "import sys; print(sys.stdin.read().upper())",
                "stdin": "hello"
            }))
            .await;
        assert!(result.success, "got error: {:?}", result.error);
        assert_eq!(result.output.as_deref().unwrap_or("").trim(), "HELLO");
        let _ = std::fs::remove_dir_all(ws);
    }
}
