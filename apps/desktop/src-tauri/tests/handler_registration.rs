//! Verifies that every `#[tauri::command]` function in `src/commands/`
//! is registered in `src/lib.rs`'s `generate_handler![]` macro.
//!
//! Forgetting to register a command was the #7 tech-debt item. This test
//! catches it at build time instead of runtime ("command not found"
//! cryptic frontend errors).

#[path = "support/handler_list.rs"]
mod handler_list;

use std::fs;
use std::path::{Path, PathBuf};

/// Scan a directory recursively for `.rs` files.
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

/// Extract every function name annotated with `#[tauri::command]` from the
/// given source. Handles both attribute styles: `#[tauri::command]` and
/// `#[command]` (the short form when `tauri::` is in scope).
fn tauri_commands_in(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[tauri::command]") || trimmed == "#[command]" {
            // Walk forward to the next `pub fn` / `pub async fn` declaration.
            // Skip intermediate attributes (e.g. #[allow(...)]) and blank
            // lines.
            for next in lines.by_ref() {
                let t = next.trim_start();
                if t.is_empty() || t.starts_with("//") || t.starts_with("#[") {
                    continue;
                }
                if let Some(name) = parse_fn_name(t) {
                    out.push(name);
                }
                break;
            }
        }
    }
    out
}

fn parse_fn_name(line: &str) -> Option<String> {
    // Matches: pub fn name(, pub async fn name(, fn name(
    let after = line.strip_prefix("pub ").unwrap_or(line);
    let after = after.strip_prefix("async ").unwrap_or(after);
    let after = after.strip_prefix("fn ")?;
    let end = after.find(['(', '<', ' ']).unwrap_or(after.len());
    Some(after[..end].to_string())
}

#[test]
fn every_tauri_command_is_registered_in_lib_rs() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let commands_dir = manifest_dir.join("src/commands");
    let lib_rs =
        fs::read_to_string(manifest_dir.join("src/lib.rs")).expect("failed to read src/lib.rs");

    // Collect every #[tauri::command] across commands/*.rs
    let mut all_commands: Vec<(String, PathBuf)> = Vec::new();
    for path in rust_files_in(&commands_dir) {
        let source = fs::read_to_string(&path).unwrap();
        for cmd in tauri_commands_in(&source) {
            all_commands.push((cmd, path.clone()));
        }
    }

    let entries = handler_list::handler_entries(&lib_rs).expect("the handler macro must parse");
    let mut missing: Vec<String> = Vec::new();
    for (cmd, path) in &all_commands {
        if !entries.iter().any(|entry| entry.function == *cmd) {
            missing.push(format!(
                "{} (defined in {})",
                cmd,
                path.strip_prefix(manifest_dir).unwrap_or(path).display()
            ));
        }
    }

    if !missing.is_empty() {
        panic!(
            "These #[tauri::command] functions are not registered in lib.rs's \
             generate_handler![] macro:\n  - {}\n\n\
             Add them to .invoke_handler(tauri::generate_handler![...]) in src/lib.rs.",
            missing.join("\n  - ")
        );
    }
}

#[test]
fn parse_fn_name_handles_common_shapes() {
    assert_eq!(
        parse_fn_name("pub async fn foo() -> Result<()> {"),
        Some("foo".into())
    );
    assert_eq!(parse_fn_name("pub fn bar(x: u32) {"), Some("bar".into()));
    assert_eq!(
        parse_fn_name("async fn baz<T: Send>() {"),
        Some("baz".into())
    );
}

#[test]
fn extracts_commands_from_simple_source() {
    let src = r#"
use foo;

#[tauri::command]
pub async fn one() -> Result<(), String> { Ok(()) }

#[tauri::command]
pub fn two() {}

// not a command
pub fn three() {}

#[tauri::command]
#[allow(clippy::needless_lifetimes)]
pub async fn four() {}
"#;
    let cmds = tauri_commands_in(src);
    assert_eq!(cmds, vec!["one", "two", "four"]);
}

// ---------------------------------------------------------------------------
// The other direction: every REGISTERED handler resolves to a real command.
//
// The test above catches "you wrote a command and forgot to register it". This
// one catches the opposite, which is the failure that actually shipped: a
// cleanup deleted `commands::llm::llm_list_providers` from `commands/llm.rs`
// but left its entry in `generate_handler![]`. That normally fails the build —
// except a stray `#[cfg(feature = "ghostty-vt-spike")]` one line above (a
// feature that is off by default) silently compiled the entry out, so the
// dangling registration never resolved and never complained. `ModelPicker`
// went on invoking `llm_list_providers` and the model-provider list was dead
// at runtime on a tree that compiled clean.
//
// Textual analysis sees through cfg gates, which is exactly why it catches
// what the compiler could not.
// ---------------------------------------------------------------------------

use handler_list::HandlerEntry;

fn handler_entries(source: &str) -> Vec<HandlerEntry> {
    handler_list::handler_entries(source).expect("the handler macro must parse")
}

/// Registered entries that do not resolve to a defined command, as
/// human-readable problems. Pure so the historical regression below can be
/// pinned without reconstructing a whole source tree.
fn unresolved_handlers(
    entries: &[HandlerEntry],
    defined: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for entry in entries {
        let gate = match &entry.cfg {
            Some(cfg) => format!(" (guarded by `{cfg}`, so the compiler never resolves it)"),
            None => String::new(),
        };
        match defined.get(&entry.function) {
            None => problems.push(format!(
                "commands::{}::{} is registered but no `#[tauri::command] fn {}` exists{gate}",
                entry.module, entry.function, entry.function
            )),
            Some(modules) if !modules.contains(&entry.module) => problems.push(format!(
                "commands::{}::{} is registered but that command lives in {}{gate}",
                entry.module,
                entry.function,
                modules
                    .iter()
                    .map(|module| format!("commands::{module}"))
                    .collect::<Vec<_>>()
                    .join(" / ")
            )),
            Some(_) => {}
        }
    }
    problems
}

#[test]
fn every_registered_handler_resolves_to_a_real_command() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lib_rs =
        fs::read_to_string(manifest_dir.join("src/lib.rs")).expect("failed to read src/lib.rs");

    // function name -> the module file(s) that define it as a command.
    let mut defined: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for path in rust_files_in(&manifest_dir.join("src/commands")) {
        let module = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        let source = fs::read_to_string(&path).unwrap();
        for command in tauri_commands_in(&source) {
            defined.entry(command).or_default().push(module.clone());
        }
    }

    let entries = handler_entries(&lib_rs);
    assert!(
        entries.len() > 100,
        "parsed only {} handler entries — the generate_handler![] list did not parse, \
         so this test is asserting nothing",
        entries.len()
    );

    let problems = unresolved_handlers(&entries, &defined);

    assert!(
        problems.is_empty(),
        "src/lib.rs registers handlers that do not resolve:\n  - {}\n\n\
         Either restore the command or delete its registration. A dangling entry \
         under a `#[cfg]` compiles clean and fails at runtime with 'command not \
         found' — the frontend keeps invoking it and nobody finds out.",
        problems.join("\n  - ")
    );
}

#[test]
fn a_cfg_gate_in_the_handler_list_sits_directly_on_its_entry() {
    // Not a ban: a genuinely optional command (see the `ghostty-vt-spike`
    // feature in Cargo.toml) may need a gated registration. The hazard is
    // PLACEMENT. Attributes bind to the next item and skip over comments, so
    //
    //     #[cfg(feature = "spike")]
    //     // LLM commands
    //     commands::llm::llm_list_providers,
    //
    // reads to a human as "this cfg heads the section" while it actually
    // guards one line — which is how a dead registration hid in plain sight.
    // Keep the gate touching the entry it gates.
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lib_rs =
        fs::read_to_string(manifest_dir.join("src/lib.rs")).expect("failed to read src/lib.rs");

    let misleading: Vec<String> = handler_entries(&lib_rs)
        .into_iter()
        .filter(|entry| entry.cfg_separated_by_comment)
        .map(|entry| {
            format!(
                "`{}` is separated from commands::{}::{} by a comment",
                entry.cfg.unwrap_or_default(),
                entry.module,
                entry.function
            )
        })
        .collect();

    assert!(
        misleading.is_empty(),
        "A `#[cfg]` in generate_handler![] must sit directly above the entry it \
         guards:\n  - {}\n\nMove the comment above the attribute.",
        misleading.join("\n  - ")
    );
}

#[test]
fn handler_entries_parses_paths_cfg_gates_and_comments() {
    let source = r#"
        .invoke_handler(tauri::generate_handler![
            // Session commands
            commands::sessions::create_session,
            commands::pty::pty_write,
            #[cfg(feature = "spike")]
            commands::spike::gated_command,
            #[cfg(feature = "spike")]
            // a misleading section header
            commands::llm::llm_list_providers,
        ])
        .run(ctx)
"#;
    let entries = handler_entries(source);
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].module, "sessions");
    assert_eq!(entries[0].function, "create_session");
    assert_eq!(entries[0].cfg, None);
    // A gate directly above its entry is fine.
    assert_eq!(entries[2].function, "gated_command");
    assert_eq!(
        entries[2].cfg.as_deref(),
        Some("#[cfg(feature = \"spike\")]")
    );
    assert!(!entries[2].cfg_separated_by_comment);
    // A gate separated by a comment is the trap.
    assert_eq!(entries[3].function, "llm_list_providers");
    assert!(entries[3].cfg_separated_by_comment);
    // Nothing after the closing bracket leaks in.
    assert!(entries.iter().all(|entry| entry.module != "run"));
}

#[test]
fn the_llm_list_providers_rot_would_have_been_caught() {
    // The exact shape of the bug, pinned so the guard cannot quietly stop
    // guarding. On 2026-07-24 `commands/llm.rs` defined `llm_provider_catalog`
    // and friends but NOT `llm_list_providers`, while lib.rs still registered
    // it under a stray `ghostty-vt-spike` gate. Everything compiled; the
    // frontend's provider list was dead.
    let lib_rs = r#"
        .invoke_handler(tauri::generate_handler![
            commands::pty::pty_context_snapshot,
            #[cfg(feature = "ghostty-vt-spike")]
            // LLM commands
            commands::llm::llm_list_providers,
            commands::llm::llm_provider_catalog,
        ])
"#;
    let defined = std::collections::HashMap::from([
        ("pty_context_snapshot".to_string(), vec!["pty".to_string()]),
        ("llm_provider_catalog".to_string(), vec!["llm".to_string()]),
    ]);

    let entries = handler_entries(lib_rs);
    let problems = unresolved_handlers(&entries, &defined);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("llm_list_providers"),
        "{}",
        problems[0]
    );
    // The message must name the cfg, because "it compiles" is the first thing
    // anyone reading this failure will assume rules the registration out.
    assert!(problems[0].contains("ghostty-vt-spike"), "{}", problems[0]);
    assert!(problems[0].contains("never resolves"), "{}", problems[0]);

    // The same list also trips the placement lint, for a different reason.
    assert!(entries
        .iter()
        .any(|entry| entry.function == "llm_list_providers" && entry.cfg_separated_by_comment));
}

#[test]
fn a_command_registered_under_the_wrong_module_is_caught() {
    // Renaming or moving a command file leaves the registration pointing at a
    // module that no longer defines it. That also compiles only until it
    // doesn't, and the message should say where the command actually lives.
    let lib_rs = r#"
        .invoke_handler(tauri::generate_handler![
            commands::sessions::llm_provider_catalog,
        ])
"#;
    let defined = std::collections::HashMap::from([(
        "llm_provider_catalog".to_string(),
        vec!["llm".to_string()],
    )]);
    let problems = unresolved_handlers(&handler_entries(lib_rs), &defined);
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].contains("lives in commands::llm"),
        "{}",
        problems[0]
    );
}
