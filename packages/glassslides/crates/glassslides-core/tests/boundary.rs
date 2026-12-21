//! Boundary lock: `glassslides-core` and `glassslides-agent` are
//! host-independent. Neither may grow an import on Tauri, the filesystem,
//! the network, child processes, or the process environment — those are
//! host-adapter concerns: the agent crate reaches sources, assets and
//! publication only through its host trait. The creation template, fonts
//! and test fixtures are bundled with `include_bytes!`; that is not host IO.
//! `#[cfg(test)]` code never ships, so the lock applies to non-test code.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn agent_root() -> PathBuf {
    crate_root().join("../glassslides-agent")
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

/// File stems declared as `#[cfg(test)] mod <stem>;` anywhere in the tree:
/// wholly test-only files.
fn test_only_files(sources: &[PathBuf]) -> HashSet<String> {
    let mut files = HashSet::new();
    for path in sources {
        let source = std::fs::read_to_string(path).expect("source is readable");
        let mut pending_cfg_test = false;
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed == "#[cfg(test)]" {
                pending_cfg_test = true;
            } else if pending_cfg_test && trimmed.starts_with("mod ") && trimmed.ends_with(';') {
                pending_cfg_test = false;
                if let Some(stem) = trimmed
                    .strip_prefix("mod ")
                    .and_then(|rest| rest.strip_suffix(';'))
                {
                    files.insert(stem.to_string());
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
        ("std::process", "child processes"),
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

#[test]
fn dependencies_stay_within_the_allowed_set() {
    let names = dependency_lines(&crate_root());
    assert_allowed(
        &names,
        &[
            "glass-opc",
            "serde",
            "serde_json",
            "quick-xml",
            "sha2",
            "zip",
            // Names the deflate backend GlassWork builds with (see Cargo.toml).
            "flate2",
            "base64",
            "schemars",
            "image",
            "resvg",
            "rustybuzz",
        ],
    );
    assert!(
        names
            .iter()
            .any(|(name, line)| name == "glass-opc" && line.contains("path =")),
        "glass-opc must be the shared path dependency, never a fork or vendored copy"
    );
}

/// The agent crate adds no IO-capable dependency: its only engine is the
/// core, and everything else is serialization and hashing.
#[test]
fn agent_dependencies_stay_within_the_allowed_set() {
    let names = dependency_lines(&agent_root());
    assert_allowed(
        &names,
        &[
            "glassslides-core",
            "serde",
            "serde_json",
            "sha2",
            "base64",
            "schemars",
        ],
    );
}

fn assert_allowed(names: &[(String, String)], allowed: &[&str]) {
    let allowed: BTreeSet<&str> = allowed.iter().copied().collect();
    let violations: Vec<&str> = names
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| !allowed.contains(name))
        .collect();
    assert!(
        violations.is_empty(),
        "unexpected dependencies: {violations:?}"
    );
}

/// Each `[dependencies]` entry of the crate at `root`: its name and line.
/// `serde.workspace = true` declares the `serde` dependency.
fn dependency_lines(root: &Path) -> Vec<(String, String)> {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("manifest is readable");
    let mut in_deps = false;
    let mut names = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_deps = line == "[dependencies]";
            continue;
        }
        if !in_deps || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name = line
            .split(['=', ' '])
            .next()
            .unwrap_or("")
            .trim()
            .split('.')
            .next()
            .unwrap_or("")
            .trim();
        if !name.is_empty() {
            names.push((name.to_string(), line.to_string()));
        }
    }
    assert!(
        !names.is_empty(),
        "{} lists no dependencies",
        root.display()
    );
    names
}
