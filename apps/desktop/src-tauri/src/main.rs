// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if glasswork_lib::cli::should_run_cli_process() {
        std::process::exit(glasswork_lib::cli::run_cli_process());
    }

    glasswork_lib::run();
}
