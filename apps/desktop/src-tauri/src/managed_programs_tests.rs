//! Real programs, stood in for by ignored tests of this same binary, so the
//! suite needs no server or runtime installed on any of the three systems.

use super::*;
use crate::agent::shell_tools::host_command;
use std::io::Write;
use std::net::{TcpListener, TcpStream};

const PATIENCE: Duration = Duration::from_secs(30);

fn wait_until(what: &str, mut happened: impl FnMut() -> bool) {
    let started = Instant::now();
    while !happened() {
        assert!(started.elapsed() < PATIENCE, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The shell command that runs one of the fixtures below.
pub(crate) fn fixture_command(name: &str) -> String {
    let test_binary = std::env::current_exe().unwrap();
    let call = if cfg!(windows) { "& " } else { "" };
    format!(
        "{call}'{}' --exact managed_programs::tests::{name} --ignored --nocapture",
        test_binary.display()
    )
}

#[test]
#[ignore = "a program the tests start, not a test"]
fn fixture_server() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "managed_programs::tests::fixture_child"])
        .args(["--ignored", "--nocapture"])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    println!("\nchild={}", child.id());
    println!("Local: http://{}/", listener.local_addr().unwrap());
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let _ = stream.read(&mut [0u8; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");
    }
    let _ = child.wait();
}

#[test]
#[ignore = "a program the tests start, not a test"]
fn fixture_child() {
    std::thread::sleep(Duration::from_secs(600));
}

#[test]
#[ignore = "a program the tests start, not a test"]
fn fixture_endless_printer() {
    let line = [b"0123456789abcde\n".repeat(512), b"newest\n".to_vec()].concat();
    let mut out = std::io::stdout().lock();
    while out.write_all(&line).is_ok() {}
}

pub(crate) struct Fixture {
    pub manager: Arc<ProgramManager>,
    folder: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let manager = ProgramManager::open(folder.path().join("programs.json"), Box::new(|_| {}));
        Self { manager, folder }
    }

    fn start(&self, thread: &str, command: &str) -> Result<String, String> {
        self.start_for_run(thread, command, None)
    }

    fn start_for_run(
        &self,
        thread: &str,
        command: &str,
        run: Option<Arc<AtomicBool>>,
    ) -> Result<String, String> {
        self.manager.start(StartProgram {
            thread_id: thread.into(),
            label: "Preview".into(),
            run,
            command: host_command(command, self.folder.path().to_str(), true),
            folder: Some(self.folder.path().to_path_buf()),
        })
    }

    /// Start the server and wait until it has printed its address.
    pub(crate) fn server(&self, thread: &str, run: Option<Arc<AtomicBool>>) -> Server {
        let id = self
            .start_for_run(thread, &fixture_command("fixture_server"), run)
            .unwrap();
        Server::reach(&self.manager, thread, &id)
    }

    fn view(&self, thread: &str, id: &str) -> ProgramView {
        self.manager.find(thread, id).unwrap().view()
    }

    fn recorded(&self) -> Vec<ProgramRecord> {
        serde_json::from_slice(&std::fs::read(self.folder.path().join("programs.json")).unwrap())
            .unwrap()
    }
}

/// A failed assertion must not leave its programs running.
impl Drop for Fixture {
    fn drop(&mut self) {
        self.manager.shutdown();
    }
}

/// The running server fixture with every process it consists of.
pub(crate) struct Server {
    pub id: String,
    address: String,
    pids: [u32; 2],
}

impl Server {
    pub(crate) fn reach(manager: &ProgramManager, thread: &str, id: &str) -> Self {
        let program = manager.find(thread, id).unwrap();
        wait_until("the server prints its address", || {
            assert!(
                program.running(),
                "it ended: {}",
                program.output.lock().text()
            );
            program.output.lock().address.is_some()
        });
        let text = program.output.lock().text();
        let child = text
            .split_once("child=")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .and_then(|pid| pid.parse().ok())
            .unwrap();
        let server = Self {
            id: id.into(),
            address: program.view().address.unwrap(),
            pids: [program.record.pid, child],
        };
        assert!(server.pids.iter().all(|pid| alive(*pid)));
        server
    }

    pub(crate) fn answers(&self) -> bool {
        let host = self
            .address
            .trim_start_matches("http://")
            .trim_end_matches('/');
        let Ok(mut stream) = TcpStream::connect(host) else {
            return false;
        };
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer.ends_with("hello")
    }

    /// Nothing is left: not the shell, not the server, not its child. An
    /// orphan is reaped by the system, a moment after it was killed.
    pub(crate) fn assert_gone(&self) {
        for pid in self.pids {
            wait_until("the process ends", || !alive(pid));
        }
        assert!(!self.answers());
    }
}

fn alive(pid: u32) -> bool {
    process_start_time(pid).is_some()
}

#[test]
#[cfg(unix)]
fn live_program_without_identity_is_stopped() {
    let fixture = Fixture::new();
    let mut pid = 0;
    let result = fixture.manager.start_with_identity(
        StartProgram {
            thread_id: "thread".into(),
            label: "sleep".into(),
            run: None,
            command: host_command("sleep 30", None, true),
            folder: None,
        },
        |child| {
            pid = child;
            None
        },
    );
    assert!(result.is_err());
    assert!(!alive(pid));
    assert!(fixture.manager.list("thread").is_empty());
}

#[test]
fn a_server_answers_until_it_is_stopped_and_its_child_goes_with_it() {
    let fixture = Fixture::new();
    let server = fixture.server("thread", None);
    assert!(server.answers());
    assert!(fixture.manager.runs_inside(fixture.folder.path()));
    assert_eq!(fixture.recorded().len(), 1);

    let stopped = fixture
        .manager
        .stop("thread", &server.id, StopCause::User)
        .unwrap();
    assert!(!stopped.running);
    assert_eq!(stopped.reason.as_deref(), Some("You stopped it."));
    server.assert_gone();
    assert!(!fixture.manager.runs_inside(fixture.folder.path()));
    wait_until("the record is cleared", || fixture.recorded().is_empty());

    fixture.manager.dismiss("thread", &server.id).unwrap();
    assert!(fixture.manager.list("thread").is_empty());
}

#[test]
fn stopping_a_run_ends_only_what_that_run_started() {
    let fixture = Fixture::new();
    let (first, second) = (Arc::default(), Arc::default());
    let earlier = fixture.server("thread", Some(Arc::clone(&first)));
    let current = fixture.server("thread", Some(Arc::clone(&second)));
    fixture.manager.stop_started_by(&second);
    current.assert_gone();
    assert_eq!(
        fixture.view("thread", &current.id).reason.as_deref(),
        Some("It stopped with the run.")
    );
    assert!(earlier.answers());
}

#[test]
fn deleting_a_thread_ends_its_programs_and_no_other_threads() {
    let fixture = Fixture::new();
    let deleted = fixture.server("deleted", None);
    let other = fixture.server("other", None);
    fixture.manager.stop_thread("deleted");
    deleted.assert_gone();
    assert!(fixture.manager.list("deleted").is_empty());
    assert!(other.answers());
}

#[test]
fn quitting_ends_everything_and_lets_nothing_start() {
    let fixture = Fixture::new();
    let servers = [fixture.server("one", None), fixture.server("two", None)];
    assert_eq!(fixture.manager.running_count(), 2);
    fixture.manager.shutdown();
    assert_eq!(fixture.manager.running_count(), 0);
    for server in servers {
        server.assert_gone();
    }
    assert!(fixture.recorded().is_empty());
    assert!(fixture
        .start("one", &fixture_command("fixture_child"))
        .unwrap_err()
        .contains("closing"));
}

#[test]
fn a_fourth_program_is_refused_until_one_stops() {
    let fixture = Fixture::new();
    let sleeper = fixture_command("fixture_child");
    let ids: Vec<String> = (0..MAX_RUNNING_PER_THREAD)
        .map(|_| fixture.start("thread", &sleeper).unwrap())
        .collect();
    let refused = fixture.start("thread", &sleeper).unwrap_err();
    assert!(
        refused.contains("already has 3 programs running") && refused.contains(&ids[0]),
        "{refused}"
    );
    // The limit is per thread.
    fixture.start("other", &sleeper).unwrap();
    fixture
        .manager
        .stop("thread", &ids[0], StopCause::Agent)
        .unwrap();
    fixture.start("thread", &sleeper).unwrap();
}

#[test]
fn a_program_that_prints_without_end_stays_inside_the_limit() {
    let fixture = Fixture::new();
    let id = fixture
        .start("thread", &fixture_command("fixture_endless_printer"))
        .unwrap();
    let program = fixture.manager.find("thread", &id).unwrap();
    wait_until("it prints far past the limit", || {
        let output = program.output.lock();
        assert!(output.kept.len() <= KEPT_OUTPUT_BYTES);
        // The buffer itself may round up, not grow.
        assert!(output.kept.capacity() <= 3 * KEPT_OUTPUT_BYTES);
        output.printed > 8 * KEPT_OUTPUT_BYTES as u64
    });
    let (view, unread) = fixture.manager.check("thread", &id).unwrap();
    assert!(view.running);
    assert!(unread.starts_with('[') && unread.contains("earlier bytes were not kept"));
    assert!(unread.contains("newest"));
    assert!(unread.len() <= KEPT_OUTPUT_BYTES + 100);
}

#[test]
fn another_threads_program_cannot_be_reached() {
    let fixture = Fixture::new();
    let server = fixture.server("thread", None);
    let manager = &fixture.manager;
    for refused in [
        manager.check("other", &server.id).map(|_| ()),
        manager
            .stop("other", &server.id, StopCause::Agent)
            .map(|_| ()),
        manager.output("other", &server.id).map(|_| ()),
        manager.dismiss("other", &server.id),
    ] {
        assert!(refused.unwrap_err().contains("in this thread"));
    }
    assert!(server.answers());
}

#[test]
fn a_program_that_ends_on_its_own_says_how() {
    let fixture = Fixture::new();
    for (command, reason) in [
        ("echo bye", "It finished on its own."),
        ("echo bye; exit 3", "It ended with an error (exit code 3)."),
    ] {
        let id = fixture.start("thread", command).unwrap();
        wait_until("it ends", || !fixture.view("thread", &id).running);
        let (view, unread) = fixture.manager.check("thread", &id).unwrap();
        assert_eq!(view.reason.as_deref(), Some(reason));
        assert_eq!(unread.trim(), "bye");
        // A second check has nothing new, while the user still sees it all.
        assert_eq!(fixture.manager.check("thread", &id).unwrap().1, "");
        assert_eq!(fixture.manager.output("thread", &id).unwrap().trim(), "bye");
    }
}

/// A stand-in for a program a crashed session left running, and the record
/// that session would have kept of it.
#[cfg(unix)]
fn left_running() -> (std::process::Child, ProgramRecord) {
    let mut command = host_command("exec sleep 600", None, true).into_std();
    let child = command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let record = ProgramRecord {
        id: "left".into(),
        thread_id: "thread".into(),
        label: "Preview".into(),
        pid: child.id(),
        started: process_start_time(child.id()).unwrap(),
        folder: Some(std::env::temp_dir()),
    };
    (child, record)
}

#[cfg(unix)]
fn relaunch(record: &ProgramRecord) -> (tempfile::TempDir, Arc<ProgramManager>) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("programs.json");
    std::fs::write(&file, serde_json::to_vec(&[record]).unwrap()).unwrap();
    let manager = ProgramManager::open(file, Box::new(|_| {}));
    (folder, manager)
}

#[cfg(unix)]
#[test]
fn a_launch_after_a_crash_offers_to_stop_what_is_still_alive() {
    let (mut child, record) = left_running();
    let (_folder, manager) = relaunch(&record);
    let left = manager.left_over();
    assert_eq!(left.len(), 1);
    assert!(left[0].running && left[0].left_over);
    assert!(manager.runs_inside(&std::env::temp_dir()));
    let stopped = manager.stop("thread", "left", StopCause::User).unwrap();
    assert_eq!(stopped.reason.as_deref(), Some("You stopped it."));
    assert!(manager.left_over().is_empty());
    child.wait().unwrap();
}

#[cfg(unix)]
#[test]
fn a_reused_process_id_is_never_stopped() {
    let (mut child, mut record) = left_running();
    // The same id, given to a process that started at another time.
    record.started.push('1');
    let (_folder, manager) = relaunch(&record);
    assert!(manager.left_over().is_empty());
    assert!(manager.stop("thread", "left", StopCause::User).is_err());
    manager.stop_thread("thread");
    manager.shutdown();
    assert!(child.try_wait().unwrap().is_none(), "it was stopped");

    // Reused only after launch: the id is checked again at the stop.
    let program = Program {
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
    };
    program.kill(StopCause::User);
    assert!(child.try_wait().unwrap().is_none(), "it was stopped");
    assert!(!program.running());

    child.kill().unwrap();
    child.wait().unwrap();
}

/// What a crash of GlassWork does on Windows: its handles close.
#[cfg(windows)]
#[test]
fn closing_the_job_ends_its_programs() {
    let command = host_command(&fixture_command("fixture_child"), None, true).into_std();
    let (mut child, tree) = ProcessTree::spawn(command).unwrap();
    assert!(alive(child.id()));
    drop(tree);
    wait_until("the job ends it", || child.try_wait().unwrap().is_some());
}

#[test]
fn only_an_address_on_this_computer_with_a_port_is_offered() {
    for (line, address) in [
        (
            "  Local:   http://localhost:5173/",
            "http://localhost:5173/",
        ),
        (
            "Serving on http://127.0.0.1:8000.",
            "http://127.0.0.1:8000/",
        ),
        ("ready (http://[::1]:4321/docs)", "http://[::1]:4321/docs"),
        ("listening on localhost:3000", "http://localhost:3000/"),
        ("url=https://localhost:8443", "https://localhost:8443/"),
        (
            "Network: http://192.168.1.5:3000/ Local: http://localhost:3000/",
            "http://localhost:3000/",
        ),
    ] {
        assert_eq!(local_address(line).as_deref(), Some(address), "{line}");
    }
    for line in [
        "Network: http://192.168.1.5:3000/",
        "http://example.com:3000/",
        "http://example.com/?to=http://localhost:3000/",
        "http://localhost.example.com:3000/",
        "http://localhost:3000@example.com:80/",
        "http://localhost@example.com:3000/",
        "http://user:secret@localhost:3000/",
        "http://0.0.0.0:8000/",
        "http://localhost/",
        "file://localhost:3000/etc",
        "localhost: ready",
    ] {
        assert_eq!(local_address(line), None, "{line}");
    }
}

#[test]
fn output_reads_as_plain_text_and_still_names_a_coloured_address() {
    let mut output = Output::default();
    assert!(!output.push(b"\x1b[32mLocal\x1b[39m: http://local"));
    assert!(output.push(b"host:\x1b[1m5173\x1b[22m/\n"));
    assert_eq!(output.address.as_deref(), Some("http://localhost:5173/"));
    assert_eq!(output.text(), "Local: http://localhost:5173/\n");
    // The first address stays: Open must not move under the user's cursor.
    assert!(!output.push(b"http://localhost:9999/\n"));
    assert_eq!(output.address.as_deref(), Some("http://localhost:5173/"));
}
