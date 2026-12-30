//! The terminal manager against real shells.

use super::history::History;
use super::output::WINDOW_BYTES;
use super::*;
use parking_lot::{Condvar, Mutex};
use portable_pty::CommandBuilder;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};

const PATIENCE: Duration = Duration::from_secs(20);
const PROMPT: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq)]
enum Event {
    Output(usize),
    Status(PtyStatus),
}

/// What one view and its session's status listener received.
#[derive(Default)]
struct Received {
    seen: Mutex<(Vec<u8>, Vec<Event>)>,
    changed: Condvar,
}

impl Received {
    fn view(self: &Arc<Self>, id: &str) -> OutputView {
        let received = self.clone();
        OutputView {
            id: id.to_string(),
            channel: Channel::new(move |body| {
                let InvokeResponseBody::Raw(bytes) = body else {
                    panic!("terminal output must be raw bytes");
                };
                let mut seen = received.seen.lock();
                seen.0.extend_from_slice(&bytes);
                seen.1.push(Event::Output(bytes.len()));
                received.changed.notify_all();
                Ok(())
            }),
            cols: 80,
            rows: 24,
            scrollback_lines: MAX_LINES,
        }
    }

    /// What came after the snapshot, which is the first message.
    fn after_snapshot(&self) -> Vec<u8> {
        let seen = self.seen.lock();
        let snapshot = seen.1.iter().find_map(|event| match event {
            Event::Output(length) => Some(*length),
            Event::Status(_) => None,
        });
        seen.0[snapshot.expect("a snapshot")..].to_vec()
    }

    fn wait_until(&self, what: &str, done: impl Fn(&[u8], &[Event]) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        let mut seen = self.seen.lock();
        while !done(&seen.0, &seen.1) {
            let late = self.changed.wait_until(&mut seen, deadline).timed_out();
            assert!(!late, "timed out waiting for {what}");
        }
    }

    fn wait_for_text(&self, text: &str) {
        self.wait_until(text, |bytes, _| {
            bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        });
    }

    fn wait_for_length(&self, length: usize) {
        self.wait_until("output", |bytes, _| bytes.len() >= length);
        // Long enough for a reader that should have stopped to overrun.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(self.seen.lock().0.len(), length);
    }
}

fn run(manager: &PtyManager, id: &str, view_id: &str, script: &str) -> Arc<Received> {
    let received = Arc::new(Received::default());
    let listener = received.clone();
    let mut command = CommandBuilder::new("/bin/sh");
    command.args(["-c", script]);
    let created = manager
        .reconnect(id, received.view(view_id), || {
            Ok(ShellRequest {
                command,
                on_status: Box::new(move |status| {
                    listener.seen.lock().1.push(Event::Status(status));
                    listener.changed.notify_all();
                }),
            })
        })
        .unwrap();
    assert!(created);
    received
}

fn reattach(manager: &PtyManager, id: &str, view_id: &str) -> Arc<Received> {
    let received = Arc::new(Received::default());
    reattach_view(manager, id, received.view(view_id));
    received
}

fn reattach_view(manager: &PtyManager, id: &str, view: OutputView) {
    let created = manager
        .reconnect(id, view, || panic!("the shell is still alive"))
        .unwrap();
    assert!(!created);
}

fn assert_closes_promptly(manager: &PtyManager, id: &str) {
    let started = Instant::now();
    manager.close_session(id);
    let took = started.elapsed();
    assert!(took < PROMPT, "close took {took:?}");
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + PATIENCE;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never came", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn three_byte_characters_arrive_whole_and_in_order_before_the_exit() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("lines.txt");
    let lines: String = (0..20_000).map(|i| format!("{i} 端末出力\n")).collect();
    std::fs::write(&file, &lines).unwrap();

    let manager = PtyManager::default();
    let script = format!("stty -opost; cat '{}'", file.display());
    let received = run(&manager, "a", "view", &script);
    received.wait_until("the exit", |_, events| {
        events.last() == Some(&Event::Status(PtyStatus::Exited))
    });

    assert!(
        String::from_utf8(received.after_snapshot()).unwrap() == lines,
        "the output differs from the file"
    );
}

#[test]
fn an_endless_shell_pauses_at_the_window_and_still_closes() {
    let manager = PtyManager::default();
    let received = run(&manager, "a", "view", "yes");
    received.wait_for_length(WINDOW_BYTES);
    manager.acknowledge("a", "view", 1000);
    received.wait_for_length(WINDOW_BYTES + 1000);
    assert_closes_promptly(&manager, "a");
}

#[test]
fn detaching_frees_a_paused_shell() {
    let directory = tempfile::tempdir().unwrap();
    let finished = directory.path().join("finished");
    let manager = PtyManager::default();
    let script = format!(
        "yes | head -c 5000000; touch '{}'; sleep 30",
        finished.display()
    );
    let received = run(&manager, "a", "view", &script);
    received.wait_for_length(WINDOW_BYTES);
    assert!(!finished.exists());
    manager.detach("a", "view");
    wait_for_file(&finished);
    manager.close_session("a");
}

#[test]
fn a_new_view_resumes_a_paused_shell_and_the_old_one_has_no_say() {
    let manager = PtyManager::default();
    let first = run(&manager, "a", "first", "yes");
    first.wait_for_length(WINDOW_BYTES);

    let second = reattach(&manager, "a", "second");
    second.wait_for_length(WINDOW_BYTES);
    manager.acknowledge("a", "first", WINDOW_BYTES);
    manager.detach("a", "first");
    second.wait_for_length(WINDOW_BYTES);
    assert_eq!(first.seen.lock().0.len(), WINDOW_BYTES);

    manager.acknowledge("a", "second", 1000);
    second.wait_for_length(WINDOW_BYTES + 1000);
    manager.close_session("a");
}

#[test]
fn lines_printed_without_a_view_come_back_once_and_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let printed = directory.path().join("printed");
    let manager = PtyManager::default();
    let script = format!(
        "echo ready; read go; seq -f 'line %g.' 5000; touch '{}'; read go; echo after; sleep 30",
        printed.display()
    );
    let first = run(&manager, "a", "first", &script);
    first.wait_for_text("ready");
    manager.detach("a", "first");
    manager.write("a", b"\n").unwrap();
    wait_for_file(&printed);

    let second = reattach(&manager, "a", "second");
    manager.write("a", b"\n").unwrap();
    second.wait_for_text("after");
    // The view can attach in the middle of a line, so look at what it shows.
    let mut shown = History::new(80, 24, MAX_LINES);
    shown.feed(&second.seen.lock().0);
    let printed = (1..=5000).map(|line| format!("line {line}."));
    let expected: Vec<String> = std::iter::once("ready".to_string())
        .chain(printed)
        .collect();
    let mut rows = shown.rows();
    rows.retain(|row| row == "ready" || row.starts_with("line"));
    assert!(rows == expected, "{} rows came back", rows.len());
    manager.close_session("a");
}

#[test]
fn attaching_gives_the_shell_the_size_of_the_view() {
    let manager = PtyManager::default();
    run(&manager, "a", "first", "read go; stty size; sleep 30");
    let second = Arc::new(Received::default());
    let mut view = second.view("second");
    (view.cols, view.rows) = (100, 30);
    reattach_view(&manager, "a", view);
    manager.write("a", b"\n").unwrap();
    second.wait_for_text("30 100");
    manager.close_session("a");
}

/// Prints "held" from a process that has left the shell's session and keeps
/// the terminal open. macOS has no `setsid` command.
const HOLD_TERMINAL: &str =
    "perl -MPOSIX -e 'fork and exit; setsid(); $| = 1; print \"held\"; sleep 10'";

#[test]
fn closing_ignores_a_program_that_left_the_session() {
    let manager = PtyManager::default();
    let held = run(&manager, "a", "view", &format!("{HOLD_TERMINAL}; cat"));
    let other = run(&manager, "b", "view", "cat");
    held.wait_for_text("held");

    assert_closes_promptly(&manager, "a");
    manager.write("b", b"still here\n").unwrap();
    other.wait_for_text("still here");
    manager.close_session("b");
}

#[test]
fn a_dead_shell_is_replaced_without_waiting_and_stays_silent() {
    let manager = PtyManager::default();
    let first = run(
        &manager,
        "a",
        "first",
        &format!("{HOLD_TERMINAL}; sleep 0.2"),
    );
    first.wait_for_text("held");
    let deadline = Instant::now() + PATIENCE;
    while manager.has_live_session("a") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }

    let started = Instant::now();
    let second = run(&manager, "a", "second", "echo fresh; cat");
    assert!(started.elapsed() < PROMPT);
    second.wait_for_text("fresh");
    let exits = |received: &Received| {
        let events = &received.seen.lock().1;
        let exit = Event::Status(PtyStatus::Exited);
        events.iter().filter(|event| **event == exit).count()
    };
    assert_eq!((exits(&first), exits(&second)), (1, 0));
    manager.close_session("a");
}

#[test]
fn a_program_that_ignores_its_input_blocks_no_other_terminal() {
    let manager = Arc::new(PtyManager::default());
    let stuck = run(&manager, "a", "view", "stty raw; echo ready; sleep 30");
    let other = run(&manager, "b", "view", "cat");
    stuck.wait_for_text("ready");

    let writing = manager.clone();
    let writer = std::thread::spawn(move || writing.write("a", &[b'x'; 1_000_000]).is_err());
    std::thread::sleep(Duration::from_millis(200));
    assert!(!writer.is_finished(), "the write should be stuck");

    manager.write("b", b"still here\n").unwrap();
    other.wait_for_text("still here");
    assert_closes_promptly(&manager, "a");
    assert!(
        super::join_within(writer, PROMPT, "close did not release the writer"),
        "the write should fail on close"
    );
    manager.close_session("b");
}

#[test]
fn a_program_in_the_foreground_counts_and_a_shell_at_its_prompt_does_not() {
    let manager = PtyManager::default();
    let shell = run(&manager, "a", "view", "echo ready; exec /bin/sh -i");
    shell.wait_for_text("ready");
    assert_eq!(manager.running_program_count(), 0);

    manager.write("a", b"sleep 30\n").unwrap();
    let deadline = Instant::now() + PATIENCE;
    while manager.running_program_count() != 1 {
        assert!(Instant::now() < deadline, "the program never counted");
        std::thread::sleep(Duration::from_millis(10));
    }
    manager.close_session("a");
    assert_eq!(manager.running_program_count(), 0);
}
