mod history;
mod manager;
mod output;
#[cfg(all(test, unix))]
mod shell_tests;
#[cfg(unix)]
mod unix_io;

pub use history::MAX_LINES;
pub use manager::{resolve_working_directory, shell_command, PtyManager, PtyStatus, ShellRequest};
pub use output::OutputView;

#[cfg(test)]
fn join_within<T>(
    thread: std::thread::JoinHandle<T>,
    timeout: std::time::Duration,
    message: &str,
) -> T {
    let deadline = std::time::Instant::now() + timeout;
    while !thread.is_finished() {
        assert!(std::time::Instant::now() < deadline, "{message}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    thread.join().unwrap()
}
