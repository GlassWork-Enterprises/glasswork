//! Boundary lock: `glassdocx-core` and `glassdocx-agent` are
//! host-independent. Neither may grow an import on Tauri, the filesystem,
//! the network, child processes, or the process environment: those are
//! host-adapter concerns, and the agent crate reaches sources and
//! publication only through its host trait. `#[cfg(test)]` code never
//! ships, so the lock applies to non-test code.
//!
//! The same reader as GlassSlides' `tests/boundary.rs`. It replaces a unit
//! test that stopped reading each file at its first `#[cfg(test)]`, which in
//! `glass_docx/mod.rs` is line 8 of several thousand, and that never opened
//! the agent crate at all.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn agent_root() -> PathBuf {
    crate_root().join("../glassdocx-agent")
}

fn rust_sources(root: &Path) -> Vec<PathBuf> {
    let mut sources = Vec::new();
    let mut stack = vec![root.join("src")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("src dir is readable") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                sources.push(path);
            }
        }
    }
    sources.sort();
    sources
}

/// File stems declared as `#[cfg(test)] mod <stem>;` anywhere in the tree,
/// or named by that declaration's `#[path = "<stem>.rs"]`: wholly test-only
/// files.
fn test_only_files(sources: &[PathBuf]) -> HashSet<String> {
    let mut files = HashSet::new();
    for path in sources {
        let source = std::fs::read_to_string(path).expect("source is readable");
        let mut pending_cfg_test = false;
        let mut pending_path: Option<String> = None;
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed == "#[cfg(test)]" {
                pending_cfg_test = true;
                pending_path = None;
            } else if let (true, Some(file)) = (
                pending_cfg_test,
                trimmed
                    .strip_prefix("#[path = \"")
                    .and_then(|rest| rest.strip_suffix(".rs\"]")),
            ) {
                pending_path = Some(file.to_string());
            } else if pending_cfg_test && trimmed.starts_with("mod ") && trimmed.ends_with(';') {
                pending_cfg_test = false;
                if let Some(stem) = pending_path.take().or_else(|| {
                    trimmed
                        .strip_prefix("mod ")
                        .and_then(|rest| rest.strip_suffix(';'))
                        .map(str::to_string)
                }) {
                    files.insert(stem);
                }
            } else if !trimmed.starts_with('#') {
                pending_cfg_test = false;
            }
        }
    }
    files
}

/// Mask of lines inside an inline `#[cfg(test)] mod <name> { ... }` block.
fn inline_test_mask(source: &str) -> Vec<bool> {
    let lines: Vec<&str> = source.lines().collect();
    let mut mask = vec![false; lines.len()];
    let mut brace_depth: i64 = 0;
    let mut in_test_mod = false;
    let mut test_mod_depth: i64 = 0;
    let mut pending_cfg_test = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed == "#[cfg(test)]" {
            pending_cfg_test = true;
        } else if pending_cfg_test
            && trimmed.starts_with("mod ")
            && trimmed.ends_with('{')
            && !trimmed.ends_with(';')
        {
            pending_cfg_test = false;
            in_test_mod = true;
            test_mod_depth = brace_depth + 1;
        } else if !trimmed.starts_with('#') {
            pending_cfg_test = false;
        }
        if in_test_mod {
            mask[index] = true;
        }
        brace_depth += line.chars().filter(|c| *c == '{').count() as i64
            - line.chars().filter(|c| *c == '}').count() as i64;
        if in_test_mod && brace_depth < test_mod_depth {
            in_test_mod = false;
        }
    }
    mask
}

#[test]
fn no_host_imports_in_core_sources() {
    assert_no_host_imports(&crate_root());
}

#[test]
fn no_host_imports_in_agent_sources() {
    assert_no_host_imports(&agent_root());
}

fn assert_no_host_imports(root: &Path) {
    let forbidden = [
        ("tauri", "the Tauri host framework"),
        ("std::fs", "the host filesystem"),
        ("std::net", "the network"),
        // `std::process::id()` names a session; only starting a process is IO.
        ("process::Command", "child processes"),
        ("std::env::", "the process environment"),
        ("std::os::", "OS-specific host APIs"),
        ("tokio", "the async host runtime"),
        ("reqwest", "the network"),
        ("rusqlite", "host storage"),
    ];
    let sources = rust_sources(root);
    assert!(!sources.is_empty(), "{} has no sources", root.display());
    let test_files = test_only_files(&sources);
    let mut violations = Vec::new();
    for path in &sources {
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        if test_files.contains(stem) {
            continue;
        }
        let source = std::fs::read_to_string(path).expect("source is readable");
        let mask = inline_test_mask(&source);
        for (line_number, line) in source.lines().enumerate() {
            if mask[line_number] {
                continue;
            }
            // Doc comments describe the boundary in prose; only code counts.
            let code = line.split("//").next().unwrap_or("");
            for (needle, reason) in &forbidden {
                if code.contains(needle) {
                    violations.push(format!(
                        "{}:{}: mentions `{needle}` ({reason})",
                        path.display(),
                        line_number + 1
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "host-boundary violations:\n{}",
        violations.join("\n")
    );
}
