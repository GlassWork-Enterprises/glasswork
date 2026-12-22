mod manager;
mod output;
#[cfg(all(test, unix))]
mod shell_tests;

pub use manager::{resolve_working_directory, shell_command, PtyManager, PtyStatus, ShellRequest};
pub use output::OutputView;
