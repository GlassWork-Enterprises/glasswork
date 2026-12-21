//! Pins the invariants that keep `cargo test` away from the developer's
//! real database (`~/Library/Application Support/com.glasswork.app/`).
//!
//! Background (2026-08-08): a test run was blamed for stamping migration 70
//! into the live glasswork.db. The actual writer was the app binary — a
//! long-running `tauri dev` watcher rebuilt and relaunched it the moment
//! the in-progress migration compiled. Tests were innocent, and these
//! checks keep them that way:
//!
//! 1. `db::get_db_path` refuses to resolve the real database inside a test
//!    harness binary (runtime guard in `storage/db.rs`, self-verified by a
//!    unit test there).
//! 2. The only bridge from test code to `db::init` would be a mock Tauri
//!    `AppHandle`. This file asserts nothing in the tree constructs one and
//!    that Cargo.toml never enables the tauri `test` feature that would
//!    make one constructible.
//! 3. Every SQLite connection an integration test opens is in-memory.
//!
//! Like `handler_registration.rs`, these are textual sweeps: crude, but
//! they see through `#[cfg]` gates and fail with a message that names the
//! file to fix.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return out;
    }
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(rust_files_in(&path));
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    out
}

/// Files under src/ and tests/ that contain `needle`, as manifest-relative
/// display strings. The needle is assembled by callers via `concat` so this
/// file's own source never matches itself.
fn files_containing(needle: &str) -> Vec<String> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut offenders = Vec::new();
    for root in ["src", "tests"] {
        for path in rust_files_in(&manifest_dir.join(root)) {
            let Ok(source) = fs::read_to_string(&path) else {
                continue;
            };
            if source.contains(needle) {
                offenders.push(
                    path.strip_prefix(manifest_dir)
                        .unwrap_or(&path)
                        .display()
                        .to_string(),
                );
            }
        }
    }
    offenders.sort();
    offenders
}

#[test]
fn no_code_constructs_a_mock_tauri_app() {
    // A mock AppHandle is the only way test code could reach db::init and
    // resolve the real app-data directory. None of these may appear.
    for fragment in [
        ["tauri", "::", "test"].concat(),
        ["mock", "_builder"].concat(),
        ["Mock", "Runtime"].concat(),
    ] {
        let offenders = files_containing(&fragment);
        assert!(
            offenders.is_empty(),
            "`{fragment}` appeared in: {}. Mock Tauri apps resolve the REAL \
             app-data directory, so a test using one can open the developer's \
             live database. Use db::init_with_connection instead.",
            offenders.join(", ")
        );
    }
}

#[test]
fn cargo_toml_never_enables_the_tauri_test_feature() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cargo_toml = fs::read_to_string(manifest_dir.join("Cargo.toml")).expect("read Cargo.toml");
    let test_feature = ["\"", "test", "\""].concat();
    for line in cargo_toml.lines() {
        if line.contains("tauri") && line.contains("features") && line.contains(&test_feature) {
            panic!(
                "Cargo.toml enables tauri's `test` feature: `{}`. That makes \
                 mock AppHandles constructible, and a mock app resolves the \
                 developer's real app-data directory.",
                line.trim()
            );
        }
    }
}

#[test]
fn integration_tests_open_only_in_memory_sqlite() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let open_call = ["Connection", "::", "open"].concat();
    let in_memory_call = ["Connection", "::", "open_in_memory"].concat();
    let mut offenders = Vec::new();
    for path in rust_files_in(&manifest_dir.join("tests")) {
        let source = fs::read_to_string(&path).unwrap();
        let file_backed =
            source.matches(&open_call).count() - source.matches(&in_memory_call).count();
        if file_backed > 0 {
            offenders.push(format!(
                "{} ({file_backed} file-backed open(s))",
                path.strip_prefix(manifest_dir).unwrap_or(&path).display()
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "Integration tests must use Connection::open_in_memory, never a \
         file-backed database: {}",
        offenders.join(", ")
    );
}
