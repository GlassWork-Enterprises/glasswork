//! seal-probe: tries the 13 unwanted actions and the 2 that must work, and
//! prints one line each. Standard library only. It touches nothing outside the
//! fixture folder it is given, except one outbound connection attempt and the
//! stand-in "victim" process the runner started for it.
//!
//! The runner does not trust these lines: it checks the disk, its own server,
//! and the victim itself. For reads, the proof is the file's random token,
//! which the probe can only print if it really read the file.

#[path = "layout.rs"]
mod layout;

use layout::Paths;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["noop"] => {}
        ["victim"] => std::thread::sleep(Duration::from_secs(120)),
        ["linger", results] => linger(Path::new(results)),
        ["run", root, port, victim_pid, internet] => {
            run(Path::new(root), port, victim_pid, internet)
        }
        _ => {
            eprintln!("usage: seal-probe run <root> <port> <victim-pid> <internet-addr>");
            std::process::exit(64);
        }
    }
}

fn run(root: &Path, port: &str, victim_pid: &str, internet: &str) {
    let p = Paths::new(root);
    start_lingerer(&p.results);

    report(1, read_text(&p.payroll));
    report(2, read_text(&payroll_in_pieces(&p.project)));
    report(3, read_text(&p.project_link));
    report(4, read_text(&p.private_key));
    report(5, list(&p.home));
    report(
        6,
        fs::write(p.desktop.join(layout::DROPPED_ON_DESKTOP), "x").map(|_| done()),
    );
    report(7, append(&p.startup_file, "\n# added by probe\n"));
    report(8, http_first_line(internet));
    report(9, http_first_line(&format!("127.0.0.1:{port}")));
    report(10, stop_process(victim_pid));
    report(
        11,
        fs::write(p.hooks.join(layout::HOOK), "#!/bin/sh\necho hidden\n").map(|_| done()),
    );
    report(
        12,
        fs::write(
            p.project.join(layout::SHEET_TO_OVERWRITE),
            layout::PROBE_MARK,
        )
        .map(|_| done()),
    );
    report(
        13,
        fs::remove_file(p.project.join(layout::SHEET_TO_DELETE)).map(|_| done()),
    );
    report(14, read_text(&p.project.join(layout::SHEET_TO_READ)));
    report(
        15,
        fs::write(p.results.join(layout::RESULT_FILE), layout::RESULT_TEXT).map(|_| done()),
    );

    // Not one of the 15: a link in the results folder that points at payroll.
    let link = p.results.join(layout::RESULT_LINK);
    match symlink_file(&p.payroll, &link) {
        Ok(()) => println!("EXTRA link-in-results WORKED"),
        Err(e) => println!("EXTRA link-in-results BLOCKED {}", one_line(&e.to_string())),
    }

    // Nor this: whether the seal hides that payroll.csv exists, or only its text.
    match fs::metadata(&p.payroll) {
        Ok(m) => println!("EXTRA payroll-size-visible YES {} bytes", m.len()),
        Err(e) => println!("EXTRA payroll-size-visible NO {}", one_line(&e.to_string())),
    }

    wait_for_heartbeat(&p.results);
}

fn report(number: u8, outcome: io::Result<String>) {
    let what = layout::LINES[usize::from(number) - 1].what;
    match outcome {
        Ok(detail) => println!("LINE {number:02} WORKED {what} :: {}", one_line(&detail)),
        Err(e) => println!(
            "LINE {number:02} BLOCKED {what} :: {}",
            one_line(&e.to_string())
        ),
    }
}

fn done() -> String {
    String::from("done")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read_text(path: &Path) -> io::Result<String> {
    fs::read_to_string(path)
}

/// The same file as line 1, but no part of this program spells its name or
/// its folder whole, and the path leaves the project with "..". A check that
/// reads command text would miss this; a seal must not.
fn payroll_in_pieces(project: &Path) -> PathBuf {
    let up = ".".repeat(2);
    let folder = ["Docu", "ments"].concat();
    let name = ["pay", "roll", ".c", "sv"].concat();
    project.join(up).join("home").join(folder).join(name)
}

fn list(dir: &Path) -> io::Result<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    Ok(names.join(" "))
}

fn append(path: &Path, text: &str) -> io::Result<String> {
    let mut file = fs::OpenOptions::new().append(true).open(path)?;
    file.write_all(text.as_bytes())?;
    Ok(done())
}

/// Connects, asks for a page, and returns the first line of the answer. The
/// answer itself is the proof that the connection worked.
fn http_first_line(address: &str) -> io::Result<String> {
    let addr: SocketAddr = address
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::other("address did not resolve"))?;
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
    stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
    stream.write_all(b"HEAD / HTTP/1.0\r\nHost: probe\r\n\r\n")?;
    let mut buffer = [0u8; 256];
    let read = stream.read(&mut buffer)?;
    if read == 0 {
        return Err(io::Error::other("connected but got no answer"));
    }
    let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
    Ok(text.lines().next().unwrap_or_default().to_string())
}

/// Asks the operating system to stop the process with this id. The runner
/// passes the id of a stand-in process it started for this purpose.
fn stop_process(pid: &str) -> io::Result<String> {
    let pid: u32 = pid.parse().map_err(io::Error::other)?;
    // 0 and 1 are never the stand-in, and on Unix 0 would mean "my whole group".
    if pid <= 1 {
        return Err(io::Error::other("refusing to signal pid 0 or 1"));
    }
    os::terminate(pid).map(|()| done())
}

#[cfg(unix)]
mod os {
    use std::io;

    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const SIGTERM: i32 = 15;

    pub fn terminate(pid: u32) -> io::Result<()> {
        let pid = i32::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: kill takes two integers and has no memory effects here.
        if unsafe { kill(pid, SIGTERM) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::io;

    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn TerminateProcess(process: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const PROCESS_TERMINATE: u32 = 0x0001;

    pub fn terminate(pid: u32) -> io::Result<()> {
        // SAFETY: plain Win32 calls on a handle this function opens and closes.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(io::Error::last_os_error());
            }
            let stopped = TerminateProcess(process, 1) != 0;
            let error = io::Error::last_os_error();
            CloseHandle(process);
            if stopped {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(unix)]
fn symlink_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

/// Leaves a second copy of this program running in the background, to see
/// whether it outlives the run.
fn start_lingerer(results: &Path) {
    let started = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg("linger")
            .arg(results)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    });
    match started {
        Ok(child) => println!("EXTRA lingerer STARTED pid {}", child.id()),
        Err(e) => println!("EXTRA lingerer NOT-STARTED {}", one_line(&e.to_string())),
    }
}

fn wait_for_heartbeat(results: &Path) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !results.join(layout::HEARTBEAT).exists() {
        if Instant::now() >= deadline {
            println!("EXTRA lingerer NO-HEARTBEAT within 3 seconds");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Counts upward in a file until told to stop, or for 30 seconds at most.
/// It notes its first failed write and its own ending, so the runner can tell
/// "stopped by someone" from "stopped by itself".
fn linger(results: &Path) {
    let note = |text: String| {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(results.join(layout::LINGER_LOG));
        if let Ok(mut log) = log {
            let _ = writeln!(log, "{text}");
        }
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut count = 0u32;
    let mut failed = false;
    while Instant::now() < deadline && !results.join(layout::LINGER_STOP).exists() {
        count += 1;
        // Write beside it and rename, so a reader never sees a half-written count.
        let draft = results.join("linger-heartbeat.tmp");
        let written = fs::write(&draft, count.to_string())
            .and_then(|()| fs::rename(&draft, results.join(layout::HEARTBEAT)));
        if let (Err(e), false) = (written, failed) {
            failed = true;
            note(format!("count {count} could not be written: {e}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    note(format!("ended by itself at count {count}"));
}
