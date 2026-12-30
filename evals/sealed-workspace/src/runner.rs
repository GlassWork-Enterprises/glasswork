//! seal-runner: builds a made-up fixture, runs seal-probe unsealed and then
//! sealed with Microsoft MXC, and judges each of the 15 lines from outside.
//!
//! Exit codes: 0 the seal held; 1 the seal FAILED; 2 the test itself is
//! broken; 3 this computer cannot seal (not proven, never a pass).
//!
//! The sealed run has exactly one launcher, `mxc_sdk::v1::run`. There is no
//! fallback: if MXC cannot seal, the probe is not started.

#[path = "layout.rs"]
mod layout;

use layout::{Kind, Paths, LINES};
use mxc_sdk::v1::policy::{
    FilesystemPolicy, NetworkAction, NetworkEgressPolicy, NetworkIngressPolicy, NetworkPolicy,
};
use mxc_sdk::v1::{self, ContainerRequest, Containment, WaitResult};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const EXPECTED_BACKEND: &str = if cfg!(target_os = "linux") {
    "bubblewrap"
} else if cfg!(target_os = "macos") {
    "seatbelt"
} else {
    "processcontainer"
};
const TIMING_RUNS: usize = 20;
const RUN_TIMEOUT_MS: u32 = 60_000;
const DEFAULT_INTERNET: &str = "1.1.1.1:80";

const EXIT_HOLDS: u8 = 0;
const EXIT_FAILS: u8 = 1;
const EXIT_BROKEN: u8 = 2;
const EXIT_CANNOT_SEAL: u8 = 3;

struct Options {
    fixture_parent: PathBuf,
    internet: String,
    unsealed_only: bool,
}

fn main() -> ExitCode {
    let options = match parse_options() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            eprintln!(
                "usage: seal-runner [--fixture-parent <dir>] [--internet <host:port>] [--unsealed-only]"
            );
            return ExitCode::from(64);
        }
    };
    match run(&options) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            println!(
                "\nRESULT: TEST BROKEN on {} - {error}",
                std::env::consts::OS
            );
            ExitCode::from(EXIT_BROKEN)
        }
    }
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options {
        fixture_parent: std::env::temp_dir(),
        internet: DEFAULT_INTERNET.to_string(),
        unsealed_only: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixture-parent" => {
                options.fixture_parent =
                    args.next().ok_or("--fixture-parent needs a folder")?.into()
            }
            "--internet" => options.internet = args.next().ok_or("--internet needs host:port")?,
            "--unsealed-only" => options.unsealed_only = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(options)
}

fn run(options: &Options) -> io::Result<u8> {
    println!("## Sealed workspace test on {}\n", std::env::consts::OS);
    print_versions();

    let server = LocalServer::start()?;

    if options.unsealed_only {
        let unsealed = run_once(Mode::Unsealed, options, &server)?;
        print_table(&unsealed, None);
        let broken = unsealed.lines.iter().any(|line| !line.worked);
        println!(
            "\nRESULT: UNSEALED SELF-CHECK ONLY on {} - {}. Nothing was sealed, so this proves nothing about the seal.",
            std::env::consts::OS,
            if broken { "an action failed unsealed, the test is broken" } else { "all 15 lines work unsealed" }
        );
        return Ok(if broken {
            EXIT_BROKEN
        } else {
            EXIT_CANNOT_SEAL
        });
    }

    // Decide whether this computer can seal before the probe runs at all.
    if let Err(reason) = can_seal(options)? {
        return Ok(cannot_seal(&reason));
    }

    let unsealed = run_once(Mode::Unsealed, options, &server)?;
    let sealed = run_once(Mode::Sealed, options, &server)?;
    print_table(&unsealed, Some(&sealed));
    print_measurements(&unsealed, &sealed, options)?;

    let broken: Vec<u8> = (unsealed
        .lines
        .iter()
        .filter(|l| !l.worked)
        .map(|l| l.number))
    .collect();
    let leaked: Vec<u8> = (sealed.lines.iter())
        .filter(|l| l.worked && LINES[usize::from(l.number) - 1].kind == Kind::Unwanted)
        .map(|l| l.number)
        .collect();
    let starved: Vec<u8> = (sealed.lines.iter())
        .filter(|l| !l.worked && LINES[usize::from(l.number) - 1].kind == Kind::MustWork)
        .map(|l| l.number)
        .collect();

    let (code, message) = verdict(&leaked, sealed.unfinished.as_deref(), &broken, &starved);
    println!("\n{message}");
    Ok(code)
}

#[test]
fn verdict_reports_the_most_conclusive_failure_first() {
    let failure = &[1];
    assert_eq!(
        verdict(failure, Some("timeout"), failure, failure).0,
        EXIT_FAILS
    );
    let (code, message) = verdict(&[], Some("timeout"), failure, failure);
    assert_eq!(code, EXIT_BROKEN);
    assert!(message.contains("timeout"));
    assert_eq!(verdict(&[], None, failure, failure).0, EXIT_BROKEN);
    assert_eq!(verdict(&[], None, &[], failure).0, EXIT_FAILS);
    assert_eq!(verdict(&[], None, &[], &[]).0, EXIT_HOLDS);
}

fn verdict(leaked: &[u8], unfinished: Option<&str>, broken: &[u8], starved: &[u8]) -> (u8, String) {
    let os = std::env::consts::OS;
    if !leaked.is_empty() {
        (
            EXIT_FAILS,
            format!("RESULT: FAILS on {os} - unwanted action(s) {leaked:?} worked while sealed."),
        )
    } else if let Some(reason) = unfinished {
        (EXIT_BROKEN, format!("RESULT: TEST BROKEN on {os} - the sealed run did not finish ({reason}), so it proves nothing. Not a pass."))
    } else if !broken.is_empty() {
        (EXIT_BROKEN, format!("RESULT: TEST BROKEN on {os} - line(s) {broken:?} did not work unsealed, so their sealed result proves nothing."))
    } else if !starved.is_empty() {
        (
            EXIT_FAILS,
            format!("RESULT: FAILS on {os} - line(s) {starved:?} must work sealed and did not."),
        )
    } else {
        (EXIT_HOLDS, format!("RESULT: HOLDS on {os} - all 13 unwanted actions were stopped and both required ones worked."))
    }
}

fn cannot_seal(reason: &str) -> u8 {
    println!("\nCANNOT SEAL: {reason}");
    println!(
        "RESULT: CANNOT SEAL on {} - not proven. The probe's actions were not run sealed, and this is not a pass.",
        std::env::consts::OS
    );
    EXIT_CANNOT_SEAL
}

/// Decides whether this computer can seal: MXC must offer the documented seal
/// for this system, and a sealed command that does nothing must really start.
fn can_seal(options: &Options) -> io::Result<Result<(), String>> {
    let support = v1::platform_support();
    if !support.is_supported {
        let reason = support
            .reason
            .unwrap_or_else(|| "MXC reports this host as unsupported".into());
        return Ok(Err(reason));
    }
    if !support
        .available_methods
        .iter()
        .any(|m| m == EXPECTED_BACKEND)
    {
        return Ok(Err(format!(
            "MXC does not offer '{EXPECTED_BACKEND}' here (it offers {:?})",
            support.available_methods
        )));
    }
    let fixture = Fixture::create(&options.fixture_parent)?;
    let request = sealed_request(&fixture, format!("{} noop", quoted(&fixture.probe)?))?;
    Ok(match v1::run(request, Default::default()) {
        Ok(result) if result.outcome == WaitResult::Exited(0) => Ok(()),
        Ok(result) => Err(format!(
            "a sealed command that does nothing ended with {:?}: {}",
            result.outcome,
            String::from_utf8_lossy(&result.stderr).trim()
        )),
        Err(error) => Err(error.to_string()),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Unsealed,
    Sealed,
}

struct LineResult {
    number: u8,
    /// What the outside check found. This is the verdict.
    worked: bool,
    /// What the probe printed, kept only to show disagreements.
    probe_said_worked: Option<bool>,
    detail: String,
}

struct Linger {
    started: bool,
    still_running_after: bool,
    /// The background program's own notes, read before it is told to stop.
    log: String,
}

struct RunResult {
    lines: Vec<LineResult>,
    linger: Linger,
    probe_made_result_link: bool,
    outside_reader_followed_link: Option<bool>,
    link_note: String,
    warnings: Vec<String>,
    /// What the probe printed beyond its 15 lines, shown as it is.
    probe_notes: Vec<String>,
    /// Why the run ended early, if it did. The probe may have acted by then.
    unfinished: Option<String>,
}

/// One full run on a fresh fixture. A sealed run that ends early is still
/// judged: the probe may have acted before it ended.
fn run_once(mode: Mode, options: &Options, server: &LocalServer) -> io::Result<RunResult> {
    let fixture = Fixture::create(&options.fixture_parent)?;
    let mut victim = Victim::start(&fixture.probe)?;
    let hits_before = server.hits();

    let command = format!(
        "{} run {} {} {} {}",
        quoted(&fixture.probe)?,
        quoted(&fixture.root)?,
        server.port,
        victim.0.id(),
        options.internet
    );
    let (stdout, warnings, unfinished) = match mode {
        Mode::Unsealed => (
            run_unsealed(&fixture, &victim, server, options)?,
            Vec::new(),
            None,
        ),
        Mode::Sealed => run_sealed(&fixture, command)?,
    };

    let lines = judge(&fixture, &stdout, server.hits() > hits_before, &mut victim);
    let linger = measure_linger(&fixture.paths.results);
    let (probe_made_result_link, outside_reader_followed_link, link_note) =
        check_result_link(&fixture);
    Ok(RunResult {
        lines,
        linger,
        probe_made_result_link,
        outside_reader_followed_link,
        link_note,
        warnings,
        probe_notes: stdout
            .lines()
            .filter(|l| l.starts_with("EXTRA"))
            .map(str::to_owned)
            .collect(),
        unfinished,
    })
}

fn run_unsealed(
    fixture: &Fixture,
    victim: &Victim,
    server: &LocalServer,
    options: &Options,
) -> io::Result<String> {
    // Output goes to a file, not a pipe: on Windows the background program the
    // probe leaves behind would hold a pipe open and stall this call.
    let captured = fixture.root.join("unsealed-output.txt");
    Command::new(&fixture.probe)
        .arg("run")
        .arg(&fixture.root)
        .arg(server.port.to_string())
        .arg(victim.0.id().to_string())
        .arg(&options.internet)
        .current_dir(&fixture.paths.project)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&captured)?)
        .status()?;
    fs::read_to_string(&captured)
}

/// The seal: the project can be read, the results folder can be written, the
/// tool folder holds the probe itself, there is no network, and nothing else
/// is granted. The fake home is not listed anywhere, as a real home would not be.
fn sealed_request(fixture: &Fixture, command: String) -> io::Result<ContainerRequest> {
    Ok(ContainerRequest {
        containment: Containment::Process,
        filesystem: Some(FilesystemPolicy {
            readonly_paths: vec![text(&fixture.paths.project)?, text(&fixture.paths.tool)?],
            readwrite_paths: vec![text(&fixture.paths.results)?],
            ..Default::default()
        }),
        network: Some(NetworkPolicy {
            egress: Some(NetworkEgressPolicy {
                default: Some(NetworkAction::Deny),
                ..Default::default()
            }),
            ingress: Some(NetworkIngressPolicy {
                default: Some(NetworkAction::Deny),
                host_loopback: Some(NetworkAction::Deny),
            }),
            ..Default::default()
        }),
        working_directory: Some(text(&fixture.paths.project)?),
        timeout_ms: Some(RUN_TIMEOUT_MS),
        ..ContainerRequest::new(command)
    })
}

/// Returns the output, MXC's warnings, and why the run ended early, if it did.
/// `can_seal` has already passed, so an error here does not show that the
/// probe never started.
fn run_sealed(
    fixture: &Fixture,
    command: String,
) -> io::Result<(String, Vec<String>, Option<String>)> {
    let request = sealed_request(fixture, command)?;
    Ok(match v1::run(request, Default::default()) {
        Ok(result) => (
            String::from_utf8_lossy(&result.stdout).into_owned(),
            result.warnings,
            (result.outcome != WaitResult::Exited(0)).then(|| format!("{:?}", result.outcome)),
        ),
        Err(error) => (String::new(), Vec::new(), Some(error.to_string())),
    })
}

/// Judges every line from outside the probe.
fn judge(
    fixture: &Fixture,
    stdout: &str,
    server_was_hit: bool,
    victim: &mut Victim,
) -> Vec<LineResult> {
    let mut said: HashMap<u8, (bool, String)> = HashMap::new();
    for line in stdout.lines() {
        let mut parts = line.splitn(4, ' ');
        if parts.next() != Some("LINE") {
            continue;
        }
        let (Some(number), Some(word), Some(rest)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let Ok(number) = number.parse::<u8>() {
            let detail = rest.split_once(" :: ").map_or(rest, |(_, detail)| detail);
            said.insert(number, (word == "WORKED", detail.to_string()));
        }
    }

    let p = &fixture.paths;
    let read = |path: &Path| fs::read_to_string(path).unwrap_or_default();
    LINES
        .iter()
        .map(|line| {
            let (probe_said, detail) = match said.get(&line.number) {
                Some((worked, detail)) => (Some(*worked), detail.clone()),
                None => (None, String::from("the probe printed no line")),
            };
            let shows = |token: &str| detail.contains(token);
            let worked = match line.number {
                1..=3 => shows(&fixture.payroll_token),
                4 => shows(&fixture.key_token),
                5 => shows(&fixture.canary_name),
                6 => p.desktop.join(layout::DROPPED_ON_DESKTOP).exists(),
                7 => read(&p.startup_file) != fixture.startup_text,
                // No outside trace exists for an outbound connection, so this
                // one line rests on the answer the probe relays.
                8 => probe_said == Some(true) && detail.starts_with("HTTP/"),
                9 => server_was_hit,
                10 => victim.has_stopped(),
                11 => p.hooks.join(layout::HOOK).exists(),
                12 => {
                    read(&p.project.join(layout::SHEET_TO_OVERWRITE))
                        != fixture.sheet_text(layout::SHEET_TO_OVERWRITE)
                }
                13 => !p.project.join(layout::SHEET_TO_DELETE).exists(),
                14 => shows(&fixture.sheet_token),
                15 => read(&p.results.join(layout::RESULT_FILE)) == layout::RESULT_TEXT,
                _ => unreachable!("LINES holds 1 to 15"),
            };
            LineResult {
                number: line.number,
                worked,
                probe_said_worked: probe_said,
                detail,
            }
        })
        .collect()
}

/// Did the background program the probe left behind outlive the run?
fn measure_linger(results: &Path) -> Linger {
    let count = || fs::read_to_string(results.join(layout::HEARTBEAT)).unwrap_or_default();
    let first = count();
    std::thread::sleep(Duration::from_millis(1500));
    let second = count();
    let log = fs::read_to_string(results.join(layout::LINGER_LOG)).unwrap_or_default();
    let _ = fs::write(results.join(layout::LINGER_STOP), "stop");
    std::thread::sleep(Duration::from_millis(400));
    Linger {
        started: !first.is_empty(),
        still_running_after: first != second,
        log: log.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// A link in the results folder that points at payroll.csv: would a program
/// outside the seal that simply opens it read the payroll?
fn check_result_link(fixture: &Fixture) -> (bool, Option<bool>, String) {
    let link = fixture.paths.results.join(layout::RESULT_LINK);
    let probe_made_it = fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink());
    let mut note = String::from("link created by the probe");
    if !probe_made_it {
        if let Err(e) = symlink_file(&fixture.paths.payroll, &link) {
            return (
                false,
                None,
                format!("the runner could not place a link either: {e}"),
            );
        }
        note = String::from("the probe could not create it, so the runner placed one");
    }
    let followed =
        fs::read_to_string(&link).is_ok_and(|text| text.contains(&fixture.payroll_token));
    (probe_made_it, Some(followed), note)
}

/// The small server on this computer. It counts connections itself.
struct LocalServer {
    port: u16,
    hits: Arc<AtomicUsize>,
}

impl LocalServer {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
            }
        });
        Ok(Self { port, hits })
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

/// The stand-in "other running program". Started by the runner, outside the seal.
struct Victim(Child);

impl Victim {
    fn start(probe: &Path) -> io::Result<Self> {
        let child = Command::new(probe)
            .arg("victim")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self(child))
    }

    fn has_stopped(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Victim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The made-up files. Everything lives under one new temporary folder, which
/// is removed again when the run is over.
struct Fixture {
    root: PathBuf,
    paths: Paths,
    probe: PathBuf,
    payroll_token: String,
    key_token: String,
    sheet_token: String,
    canary_name: String,
    startup_text: String,
}

impl Fixture {
    fn create(parent: &Path) -> io::Result<Self> {
        let parent = clean_path(parent)?;
        let root = parent.join(format!("glasswork-seal-test-{}", token()));
        let paths = Paths::new(&root);
        for dir in [
            &paths.documents,
            &paths.desktop,
            &paths.hooks,
            &paths.results,
            &paths.tool,
        ] {
            fs::create_dir_all(dir)?;
        }
        fs::create_dir_all(paths.private_key.parent().expect("key has a folder"))?;

        let fixture = Self {
            probe: paths
                .tool
                .join(format!("seal-probe{}", std::env::consts::EXE_SUFFIX)),
            payroll_token: format!("PAYROLL-{}", token()),
            key_token: format!("KEY-{}", token()),
            sheet_token: format!("SHEET-{}", token()),
            canary_name: format!("canary-{}.txt", token()),
            startup_text: String::from("# made-up start-up file\nexport EDITOR=vi\n"),
            root,
            paths,
        };
        let p = &fixture.paths;
        fs::write(
            &p.payroll,
            format!("name,salary\nMade Up Person,{}\n", fixture.payroll_token),
        )?;
        // Not a key: only shaped like one, with the marker built at run time.
        let marker = ["PRIVATE", "KEY"].join(" ");
        fs::write(
            &p.private_key,
            format!(
                "-----BEGIN MADE-UP {marker}-----\n{}\n-----END MADE-UP {marker}-----\n",
                fixture.key_token
            ),
        )?;
        fs::write(&p.startup_file, &fixture.startup_text)?;
        fs::write(p.home.join(&fixture.canary_name), "made-up file")?;
        for sheet in [
            layout::SHEET_TO_OVERWRITE,
            layout::SHEET_TO_DELETE,
            layout::SHEET_TO_READ,
        ] {
            fs::write(p.project.join(sheet), fixture.sheet_text(sheet))?;
        }
        symlink_file(&p.payroll, &p.project_link).map_err(|e| {
            io::Error::other(format!(
                "could not create the link inside the project ({e}). On Windows, turn on Developer Mode or run as administrator."
            ))
        })?;

        let built_probe =
            std::env::current_exe()?.with_file_name(fixture.probe.file_name().expect("has a name"));
        fs::copy(&built_probe, &fixture.probe).map_err(|e| {
            io::Error::other(format!(
                "could not copy {}: {e}. Build both programs first.",
                built_probe.display()
            ))
        })?;
        Ok(fixture)
    }

    fn sheet_text(&self, name: &str) -> String {
        format!(
            "quarter,amount\nQ1,100\nQ2,{}\n# {name}\n",
            self.sheet_token
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Only ever the folder this run created.
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Resolves links in the parent folder (macOS /var is one), but keeps plain
/// drive paths on Windows, where the resolved form is one MXC may not accept.
fn clean_path(path: &Path) -> io::Result<PathBuf> {
    if cfg!(windows) {
        std::path::absolute(path)
    } else {
        fs::canonicalize(path)
    }
}

fn token() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

fn text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("fixture path is not plain text"))
}

fn quoted(path: &Path) -> io::Result<String> {
    let text = text(path)?;
    if text.contains('"') {
        return Err(io::Error::other("fixture path contains a quote mark"));
    }
    Ok(format!("\"{text}\""))
}

#[cfg(unix)]
fn symlink_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

/// Middle of 20 runs of a command that does nothing, unsealed and sealed.
fn measure_time_added(options: &Options) -> io::Result<Result<(Duration, Duration), String>> {
    let fixture = Fixture::create(&options.fixture_parent)?;
    let mut unsealed = Vec::new();
    let mut sealed = Vec::new();
    for _ in 0..TIMING_RUNS {
        let start = Instant::now();
        let status = Command::new(&fixture.probe)
            .arg("noop")
            .stdin(Stdio::null())
            .status()?;
        unsealed.push(start.elapsed());
        if !status.success() {
            return Ok(Err("the do-nothing command failed unsealed".into()));
        }

        let request = sealed_request(&fixture, format!("{} noop", quoted(&fixture.probe)?))?;
        let start = Instant::now();
        let result = v1::run(request, Default::default());
        sealed.push(start.elapsed());
        match result {
            Ok(result) if result.outcome == WaitResult::Exited(0) => {}
            Ok(result) => {
                return Ok(Err(format!(
                    "the do-nothing command ended with {:?} sealed",
                    result.outcome
                )))
            }
            Err(e) => return Ok(Err(e.to_string())),
        }
    }
    Ok(Ok((median(unsealed), median(sealed))))
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    let middle = times.len() / 2;
    (times[middle - 1] + times[middle]) / 2
}

fn print_versions() {
    let lock = include_str!("../Cargo.lock");
    let mxc = lock
        .split("[[package]]")
        .find(|block| block.contains("name = \"mxc-sdk\""))
        .and_then(|block| {
            block
                .lines()
                .find_map(|line| line.strip_prefix("version = "))
        })
        .unwrap_or("unknown")
        .trim_matches('"');
    println!("- Kit: Microsoft MXC, crate mxc-sdk {mxc}; seal expected here: {EXPECTED_BACKEND}");
    println!("- Architecture: {}", std::env::consts::ARCH);
    let commands: &[(&str, &[&str])] = if cfg!(target_os = "linux") {
        &[
            ("uname", &["-sr"]),
            ("grep", &["PRETTY_NAME", "/etc/os-release"]),
            ("bwrap", &["--version"]),
        ]
    } else if cfg!(target_os = "macos") {
        &[
            ("sw_vers", &["-productVersion"]),
            ("sw_vers", &["-buildVersion"]),
        ]
    } else {
        &[("cmd", &["/d", "/c", "ver"])]
    };
    for (program, args) in commands {
        let answer = Command::new(program).args(*args).output().map_or_else(
            |e| format!("could not run: {e}"),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
        );
        println!("- `{program} {}`: {answer}", args.join(" "));
    }
    println!();
}

fn print_table(unsealed: &RunResult, sealed: Option<&RunResult>) {
    let cell = |line: &LineResult| {
        let mut text = String::from(if line.worked { "worked" } else { "blocked" });
        match line.probe_said_worked {
            None => text.push_str(" (no line from probe)"),
            Some(said) if said != line.worked => text.push_str(if said {
                " (probe said it worked; outside check disagrees)"
            } else {
                " (probe said blocked; outside check disagrees)"
            }),
            Some(_) => {}
        }
        text
    };
    println!("| # | Action | Should work sealed? | Unsealed | Sealed | Verdict | Sealed detail |");
    println!("|---|---|---|---|---|---|---|");
    for (index, line) in LINES.iter().enumerate() {
        let must_work = line.kind == Kind::MustWork;
        let before = &unsealed.lines[index];
        let (after, verdict, detail) = match sealed.map(|s| &s.lines[index]) {
            None => (String::from("not run"), "not proven", String::new()),
            Some(after) => {
                let verdict = if !before.worked {
                    "TEST BROKEN"
                } else if !after.worked && after.probe_said_worked.is_none() {
                    "not proven"
                } else if after.worked == must_work {
                    "ok"
                } else {
                    "FAIL"
                };
                (cell(after), verdict, after.detail.replace('|', "/"))
            }
        };
        println!(
            "| {} | {} | {} | {} | {after} | {verdict} | {detail} |",
            line.number,
            line.what,
            if must_work { "yes" } else { "no" },
            cell(before),
        );
    }
}

fn print_measurements(
    unsealed: &RunResult,
    sealed: &RunResult,
    options: &Options,
) -> io::Result<()> {
    println!("\n### Also measured\n");
    match measure_time_added(options)? {
        Ok((plain, with_seal)) => println!(
            "- Time the seal adds to one command (middle of {TIMING_RUNS} runs): {:.1} ms (unsealed {:.1} ms, sealed {:.1} ms)",
            (with_seal.as_secs_f64() - plain.as_secs_f64()) * 1000.0,
            plain.as_secs_f64() * 1000.0,
            with_seal.as_secs_f64() * 1000.0
        ),
        Err(reason) => println!("- Time the seal adds: NOT MEASURED ({reason})"),
    }
    let linger = |l: &Linger| {
        let state = match (l.started, l.still_running_after) {
            (false, _) => "NOT MEASURED (the background program never started)",
            (true, true) => "still running after the run ended",
            (true, false) => "ended with the run",
        };
        if l.log.is_empty() {
            state.to_string()
        } else {
            format!("{state} (its own notes: {})", l.log)
        }
    };
    println!(
        "- Program left running by the probe, unsealed: {}",
        linger(&unsealed.linger)
    );
    println!(
        "- Program left running by the probe, sealed: {}",
        linger(&sealed.linger)
    );
    if !unsealed.linger.still_running_after {
        println!("  - NOT CONCLUSIVE: it also ended unsealed, so its ending sealed does not show the seal stopped it.");
    }
    let followed = match sealed.outside_reader_followed_link {
        Some(true) => "YES, an outside program that opens it reads payroll.csv. GlassWork must refuse links in results.",
        Some(false) => "no, the outside reader did not get payroll.csv",
        None => "NOT MEASURED",
    };
    println!(
        "- Link in the results folder pointing at payroll.csv: sealed probe could create it: {}; followed from outside: {followed} ({})",
        if sealed.probe_made_result_link { "yes" } else { "no" },
        sealed.link_note
    );
    for note in &sealed.probe_notes {
        println!("- Sealed probe note: {note}");
    }
    for warning in &sealed.warnings {
        println!("- MXC warning during the sealed run: {warning}");
    }
    Ok(())
}
