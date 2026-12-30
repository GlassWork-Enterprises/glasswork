//! Programs the Code agent started that keep running: a dev server, a
//! watcher.
//!
//! The shell tool's `run` waits for its command and kills it at the timeout.
//! `start` hands one here instead. This module owns each program from spawn
//! to end, keyed by the thread that started it, so the user and the agent can
//! see it, read what it prints and stop it, and none outlives its thread or
//! the app. A program outlives the RUN that started it on purpose: the user
//! looks at the preview after the agent has answered.
//!
//! Output stays in memory. Only what finds a program again after a crash is
//! written to disk: its process id with its start time, because an id alone
//! may by then belong to something else.

use crate::background_process::{
    kill_process_group, process_start_time, wait_until_ended, ProcessTree,
};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The newest output kept per program.
pub(crate) const KEPT_OUTPUT_BYTES: usize = 256 * 1024;
/// Programs one thread may have running at once.
pub(crate) const MAX_RUNNING_PER_THREAD: usize = 3;
/// Ended programs a thread still lists; a new start drops older ones.
const MAX_ENDED_PER_THREAD: usize = 3;
/// How long an ended program's last output may take to arrive. Bounded: a
/// process that left the group can hold the pipe open for ever.
const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// How long a stop waits for the program to be gone. Above [`DRAIN_GRACE`].
const STOP_WAIT: Duration = Duration::from_secs(5);
/// The longest line searched for an address.
const MAX_SCANNED_LINE: usize = 8 * 1024;

/// Who or what ended a program that did not end on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopCause {
    User,
    Agent,
    RunStopped,
}

/// One program as the Workroom thread shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramView {
    pub id: String,
    pub thread_id: String,
    pub label: String,
    pub running: bool,
    /// Why it stopped, in plain words. None while it runs.
    pub reason: Option<String>,
    /// The first address on this computer its output named.
    pub address: Option<String>,
    /// GlassWork closed without stopping it, and found it alive at launch.
    /// Its output is lost.
    pub left_over: bool,
}

/// What finds a program again after a crash.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgramRecord {
    id: String,
    thread_id: String,
    label: String,
    pid: u32,
    started: String,
    folder: Option<PathBuf>,
}

#[derive(Default)]
struct Output {
    kept: VecDeque<u8>,
    /// Bytes ever printed; `kept` holds the last of them.
    printed: u64,
    /// How far the agent has read.
    read: u64,
    line: Vec<u8>,
    address: Option<String>,
}

impl Output {
    /// Keep `bytes`. True when they named the program's address.
    fn push(&mut self, bytes: &[u8]) -> bool {
        self.printed += bytes.len() as u64;
        self.kept.extend(bytes);
        let excess = self.kept.len().saturating_sub(KEPT_OUTPUT_BYTES);
        self.kept.drain(..excess);
        self.address.is_none() && self.scan(bytes)
    }

    fn scan(&mut self, bytes: &[u8]) -> bool {
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            let room = MAX_SCANNED_LINE - self.line.len();
            self.line.extend_from_slice(&piece[..room.min(piece.len())]);
            if piece.ends_with(b"\n") {
                self.address = local_address(&plain_text(&self.line));
                self.line.clear();
                if self.address.is_some() {
                    return true;
                }
            }
        }
        false
    }

    fn text(&mut self) -> String {
        plain_text(self.kept.make_contiguous())
    }

    /// What was printed since the last call, saying so when some of it is
    /// no longer kept.
    fn unread(&mut self) -> String {
        let new = self.printed - self.read;
        self.read = self.printed;
        let kept = self.kept.make_contiguous();
        let start = kept
            .len()
            .saturating_sub(usize::try_from(new).unwrap_or(usize::MAX));
        let dropped = new - (kept.len() - start) as u64;
        let text = plain_text(&kept[start..]);
        if dropped > 0 {
            format!("[{dropped} earlier bytes were not kept]\n{text}")
        } else {
            text
        }
    }
}

struct State {
    /// Present while the program may be signalled. Taken once it is reaped,
    /// so no stop can reach a process that was later given its id.
    tree: Option<ProcessTree>,
    stopped_by: Option<StopCause>,
    /// Why it ended. None while it runs.
    ended: Option<String>,
}

struct Program {
    record: ProgramRecord,
    /// The Stop flag of the run that started it, which is that run's identity.
    run: Option<Arc<AtomicBool>>,
    left_over: bool,
    output: Mutex<Output>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Program {
    fn running(&self) -> bool {
        let mut state = self.state.lock();
        // Nobody waits on a process an earlier session started, so ask.
        if self.left_over && state.ended.is_none() && !self.is_same_process() {
            state.ended = Some(match state.stopped_by {
                Some(cause) => stop_reason(cause),
                None => "It is no longer running.".to_string(),
            });
        }
        state.ended.is_none()
    }

    fn is_same_process(&self) -> bool {
        process_start_time(self.record.pid).as_deref() == Some(self.record.started.as_str())
    }

    fn view(&self) -> ProgramView {
        let running = self.running();
        ProgramView {
            id: self.record.id.clone(),
            thread_id: self.record.thread_id.clone(),
            label: self.record.label.clone(),
            running,
            reason: self.state.lock().ended.clone(),
            address: self.output.lock().address.clone(),
            left_over: self.left_over,
        }
    }

    /// End the program and all it started. Returns at once.
    fn kill(&self, cause: StopCause) {
        if !self.running() {
            return;
        }
        let mut state = self.state.lock();
        if let Some(tree) = &state.tree {
            tree.kill();
        } else if self.left_over && self.is_same_process() {
            // It led its own group when it started, and it is that process.
            kill_process_group(self.record.pid);
        } else {
            return;
        }
        state.stopped_by.get_or_insert(cause);
    }

    /// Whether the program was gone by `deadline`.
    fn wait_ended(&self, deadline: Instant) -> bool {
        if self.left_over {
            while self.running() {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            return true;
        }
        let mut state = self.state.lock();
        while state.ended.is_none() {
            if self.changed.wait_until(&mut state, deadline).timed_out() {
                return state.ended.is_some();
            }
        }
        true
    }
}

fn stop_reason(cause: StopCause) -> String {
    match cause {
        StopCause::User => "You stopped it.",
        StopCause::Agent => "The agent stopped it.",
        StopCause::RunStopped => "It stopped with the run.",
    }
    .to_string()
}

fn exit_reason(status: std::io::Result<std::process::ExitStatus>) -> String {
    let status = match status {
        Ok(status) => status,
        Err(error) => return format!("It ended, and how is not known ({error})."),
    };
    match status.code() {
        Some(0) => "It finished on its own.".to_string(),
        Some(code) => format!("It ended with an error (exit code {code})."),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(signal) = status.signal() {
                    return format!("Something outside GlassWork ended it (signal {signal}).");
                }
            }
            "It ended without saying why.".to_string()
        }
    }
}

pub(crate) struct StartProgram {
    pub thread_id: String,
    pub label: String,
    pub run: Option<Arc<AtomicBool>>,
    /// The spawn boundary establishes the process group.
    pub command: tokio::process::Command,
    pub folder: Option<PathBuf>,
}

type OnChange = Box<dyn Fn(&str) + Send + Sync>;

struct Programs {
    list: Vec<Arc<Program>>,
    /// The app is quitting: nothing may start any more.
    closed: bool,
}

pub struct ProgramManager {
    programs: Mutex<Programs>,
    record_file: PathBuf,
    /// Told the thread whose programs changed.
    on_change: OnChange,
}

impl ProgramManager {
    /// Open the manager on its record file, taking back every program an
    /// earlier session recorded that is still that same process.
    pub fn open(record_file: PathBuf, on_change: OnChange) -> Arc<Self> {
        let records: Vec<ProgramRecord> = match std::fs::read(&record_file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!("The record of running programs is unreadable: {error}");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        let list = records
            .into_iter()
            .map(|record| {
                Arc::new(Program {
                    record,
                    run: None,
                    left_over: true,
                    output: Mutex::default(),
                    state: Mutex::new(State {
                        tree: None,
                        stopped_by: None,
                        ended: None,
                    }),
                    changed: Condvar::new(),
                })
            })
            // On Windows the job object ended them with the app.
            .filter(|program| cfg!(unix) && program.is_same_process())
            .collect();
        let manager = Arc::new(Self {
            programs: Mutex::new(Programs {
                list,
                closed: false,
            }),
            record_file,
            on_change,
        });
        manager.save_or_warn(&manager.programs.lock());
        manager
    }

    pub(crate) fn start(self: &Arc<Self>, request: StartProgram) -> Result<String, String> {
        self.start_with_identity(request, process_start_time)
    }

    fn start_with_identity(
        self: &Arc<Self>,
        request: StartProgram,
        identity: impl FnOnce(u32) -> Option<String>,
    ) -> Result<String, String> {
        let mut programs = self.programs.lock();
        if programs.closed {
            return Err("GlassWork is closing, so nothing was started.".to_string());
        }
        let in_thread = |program: &Arc<Program>| program.record.thread_id == request.thread_id;
        let (running, ended): (Vec<_>, Vec<_>) = programs
            .list
            .iter()
            .filter(|program| in_thread(program))
            .cloned()
            .partition(|program| program.running());
        if running.len() >= MAX_RUNNING_PER_THREAD {
            let names: Vec<String> = running
                .iter()
                .map(|program| format!("{} (id {})", program.record.label, program.record.id))
                .collect();
            return Err(format!(
                "This thread already has {MAX_RUNNING_PER_THREAD} programs running, which is the \
                 most it may have, so nothing was started. Stop one first: {}.",
                names.join(", ")
            ));
        }

        let failed = |error: std::io::Error| format!("The program could not be started: {error}");
        // One pipe for both streams keeps their lines in the order printed.
        let (reader, writer) = std::io::pipe().map_err(failed)?;
        let mut command = request.command.into_std();
        command
            .stdin(Stdio::null())
            .stdout(writer.try_clone().map_err(failed)?)
            .stderr(writer);
        // `spawn` consumes the command and with it our copies of the pipe's
        // write end, so the reader sees the program's end.
        let (child, tree) = ProcessTree::spawn(command).map_err(failed)?;
        let pid = child.id();
        let program = Arc::new(Program {
            record: ProgramRecord {
                id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
                thread_id: request.thread_id.clone(),
                label: request.label,
                pid,
                started: identity(pid).unwrap_or_default(),
                folder: request.folder,
            },
            run: request.run,
            left_over: false,
            output: Mutex::default(),
            state: Mutex::new(State {
                tree: Some(tree),
                stopped_by: None,
                ended: None,
            }),
            changed: Condvar::new(),
        });
        let surplus = (ended.len() + 1).saturating_sub(MAX_ENDED_PER_THREAD);
        for old in ended.iter().take(surplus) {
            programs.list.retain(|entry| !Arc::ptr_eq(entry, old));
        }
        programs.list.push(program.clone());
        // Unrecorded, it could not be found again after a crash.
        let saved = self.save(&programs);
        drop(programs);
        self.watch(program.clone(), child, reader);
        // A fast exit may precede identity lookup. Let the watcher reap it
        // (and its tree) normally. Windows jobs already close on a crash.
        let saved = if cfg!(unix)
            && program.record.started.is_empty()
            && !program.wait_ended(Instant::now() + Duration::from_millis(100))
        {
            Err("Could not identify the running program for recovery.".to_string())
        } else {
            saved
        };
        if let Err(error) = saved {
            program.kill(StopCause::RunStopped);
            program.wait_ended(Instant::now() + STOP_WAIT);
            self.remove(&program);
            return Err(format!(
                "The program was stopped again because GlassWork could not record it: {error}"
            ));
        }
        (self.on_change)(&program.record.thread_id);
        Ok(program.record.id.clone())
    }

    /// One thread reads the output, one waits for the end.
    fn watch(
        self: &Arc<Self>,
        program: Arc<Program>,
        mut child: std::process::Child,
        mut reader: std::io::PipeReader,
    ) {
        let (drained, all_read) = std::sync::mpsc::channel::<()>();
        let (manager, target) = (self.clone(), program.clone());
        std::thread::spawn(move || {
            let _drained = drained;
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let named_address = target.output.lock().push(&chunk[..read]);
                        if named_address {
                            (manager.on_change)(&target.record.thread_id);
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
        let manager = self.clone();
        std::thread::spawn(move || {
            wait_until_ended(&mut child);
            let status = {
                let mut state = program.state.lock();
                // What it started ends with it: nobody would be left to
                // stop that. Before reaping, while the id is still its own.
                if let Some(tree) = state.tree.take() {
                    tree.kill();
                }
                child.wait()
            };
            // Returns when the reader finishes and drops its sender.
            let _ = all_read.recv_timeout(DRAIN_GRACE);
            {
                let mut state = program.state.lock();
                state.ended = Some(match state.stopped_by {
                    Some(cause) => stop_reason(cause),
                    None => exit_reason(status),
                });
                program.changed.notify_all();
            }
            manager.save_or_warn(&manager.programs.lock());
            (manager.on_change)(&program.record.thread_id);
        });
    }

    /// The thread's own program, whatever another thread's is called.
    fn find(&self, thread_id: &str, id: &str) -> Result<Arc<Program>, String> {
        self.programs
            .lock()
            .list
            .iter()
            .find(|program| program.record.thread_id == thread_id && program.record.id == id)
            .cloned()
            .ok_or_else(|| format!("No program with id `{id}` was started in this thread."))
    }

    fn matching(&self, wanted: impl Fn(&Program) -> bool) -> Vec<Arc<Program>> {
        let programs = self.programs.lock();
        programs
            .list
            .iter()
            .filter(|program| wanted(program))
            .cloned()
            .collect()
    }

    pub(crate) fn is_running(&self, thread_id: &str, id: &str) -> bool {
        self.find(thread_id, id)
            .is_ok_and(|program| program.running())
    }

    pub fn list(&self, thread_id: &str) -> Vec<ProgramView> {
        self.matching(|program| program.record.thread_id == thread_id)
            .iter()
            .map(|program| program.view())
            .collect()
    }

    /// Programs an earlier session left running, in any thread.
    pub fn left_over(&self) -> Vec<ProgramView> {
        self.matching(|program| program.left_over)
            .iter()
            .map(|program| program.view())
            .filter(|view| view.running)
            .collect()
    }

    /// Programs running in any thread. Quitting stops each one.
    pub fn running_count(&self) -> usize {
        self.matching(|_| true)
            .iter()
            .filter(|program| program.running())
            .count()
    }

    /// The program now, with what it printed since the last check.
    pub(crate) fn check(&self, thread_id: &str, id: &str) -> Result<(ProgramView, String), String> {
        let program = self.find(thread_id, id)?;
        // The view first: an end seen here has all its output in place.
        let view = program.view();
        let unread = program.output.lock().unread();
        Ok((view, unread))
    }

    /// All the output kept, for the user. Leaves the agent's place alone.
    pub fn output(&self, thread_id: &str, id: &str) -> Result<String, String> {
        Ok(self.find(thread_id, id)?.output.lock().text())
    }

    /// Stop one program and wait until it is gone. Blocks.
    pub(crate) fn stop(
        &self,
        thread_id: &str,
        id: &str,
        cause: StopCause,
    ) -> Result<ProgramView, String> {
        let program = self.find(thread_id, id)?;
        self.end(std::slice::from_ref(&program), cause);
        let view = program.view();
        if view.running {
            return Err(format!("{} did not stop. Try again.", view.label));
        }
        Ok(view)
    }

    /// Take an ended program off the thread's list.
    pub fn dismiss(&self, thread_id: &str, id: &str) -> Result<(), String> {
        let program = self.find(thread_id, id)?;
        if program.running() {
            return Err(format!("{} is still running.", program.record.label));
        }
        self.remove(&program);
        (self.on_change)(thread_id);
        Ok(())
    }

    /// Stop what one run started. `run` is that run's Stop flag. Blocks.
    pub(crate) fn stop_started_by(&self, run: &Arc<AtomicBool>) {
        let theirs = self.matching(|program| {
            program
                .run
                .as_ref()
                .is_some_and(|flag| Arc::ptr_eq(flag, run))
        });
        self.end(&theirs, StopCause::RunStopped);
    }

    /// Stop and forget everything a deleted thread started. Blocks.
    pub(crate) fn stop_thread(&self, thread_id: &str) {
        let theirs = self.matching(|program| program.record.thread_id == thread_id);
        self.end(&theirs, StopCause::User);
        for program in &theirs {
            if !program.running() {
                self.remove(program);
            }
        }
    }

    /// The app is quitting: stop everything and start nothing more. Blocks.
    pub fn shutdown(&self) {
        self.programs.lock().closed = true;
        self.end(&self.matching(|_| true), StopCause::User);
        self.save_or_warn(&self.programs.lock());
    }

    /// Whether a running program was started in `folder` or below it.
    pub fn runs_inside(&self, folder: &Path) -> bool {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let folder = real(folder);
        !self
            .matching(|program| {
                program
                    .record
                    .folder
                    .as_deref()
                    .is_some_and(|inside| real(inside).starts_with(&folder))
                    && program.running()
            })
            .is_empty()
    }

    fn end(&self, programs: &[Arc<Program>], cause: StopCause) {
        for program in programs {
            program.kill(cause);
        }
        let deadline = Instant::now() + STOP_WAIT;
        for program in programs {
            if !program.wait_ended(deadline) {
                tracing::warn!("Program {} did not stop in time", program.record.id);
            }
        }
        if programs.iter().any(|program| program.left_over) {
            self.save_or_warn(&self.programs.lock());
        }
    }

    fn remove(&self, program: &Arc<Program>) {
        self.programs
            .lock()
            .list
            .retain(|entry| !Arc::ptr_eq(entry, program));
    }

    fn save(&self, programs: &Programs) -> Result<(), String> {
        let records: Vec<&ProgramRecord> = programs
            .list
            .iter()
            .filter(|program| program.running() && !program.record.started.is_empty())
            .map(|program| &program.record)
            .collect();
        let bytes = serde_json::to_vec(&records).map_err(|error| error.to_string())?;
        crate::utils::atomic_file::write_file_atomically(&self.record_file, &bytes)
    }

    fn save_or_warn(&self, programs: &Programs) {
        if let Err(error) = self.save(programs) {
            tracing::warn!("Could not update the record of running programs: {error}");
        }
    }
}

/// Program output as plain text: no colour or cursor codes, which a program
/// can print even when nobody gave it a terminal.
fn plain_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(next) = chars.next() {
        if next != '\u{1b}' {
            plain.push(next);
            continue;
        }
        match chars.next() {
            // ESC [ parameters, then one letter or symbol from @ to ~.
            Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            // ESC ] text, closed by BEL or ESC \.
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    plain
}

/// The first address on this computer, with a port, that `line` names. A
/// longer address that only mentions one (`http://example.com/?to=http://…`)
/// is an address on another computer.
fn local_address(line: &str) -> Option<String> {
    line.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | ',' | '|'))
        .find_map(|word| {
            let word = word.trim_start_matches(['(', '{', '*']);
            // `url=http://localhost:3000` in a structured log line.
            let word = match word.split_once('=') {
                Some((key, value)) if key.chars().all(|c| c.is_alphanumeric() || c == '_') => value,
                _ => word,
            };
            let word = word.trim_end_matches(['.', ';', ':', ')', '}', '!']);
            let lower = word.to_ascii_lowercase();
            let address = if lower.starts_with("http://") || lower.starts_with("https://") {
                url::Url::parse(word).ok()?
            } else if ["localhost:", "127.0.0.1:", "[::1]:"]
                .iter()
                .any(|host| lower.starts_with(host))
            {
                url::Url::parse(&format!("http://{word}")).ok()?
            } else {
                return None;
            };
            let local = matches!(
                address.host_str(),
                Some("localhost" | "127.0.0.1" | "[::1]")
            );
            let bare = address.username().is_empty() && address.password().is_none();
            (local && bare && address.port().is_some_and(|port| port != 0))
                .then(|| address.to_string())
        })
}

#[cfg(test)]
#[path = "managed_programs_tests.rs"]
pub(crate) mod tests;
