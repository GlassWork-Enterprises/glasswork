//! GLASSSHEET BOUNDARY LOCK: the spreadsheet substrate may not grow new
//! dependencies on its host, and may not grow new process-global state.
//!
//! `src/sheet_core/` and `src/spreadsheet/` are what becomes the independent
//! GlassSheet engine. Until that extraction, nothing but review kept host
//! layers out of them: `sheet_core/mod.rs` says "Nothing in here may gain a
//! `crate::` import" and no test checked it. These locks read the sources
//! and freeze today's coupling as a ratchet:
//!
//! - every crate module and host crate the substrate reaches is listed, and a
//!   new one fails;
//! - the host layers it already touches (agent tools, Tauri) stay confined to
//!   the one file that touches them today;
//! - every `static` in the substrate and its storage adapter is listed.
//!
//! Each list is compared for EQUALITY, so removing a dependency fails too
//! until its entry is deleted: the lists only shrink, and they are the
//! worklist for making the engine re-entrant.
//!
//! Only production code counts. `#[cfg(test)]` items and test-only files are
//! skipped; comments are ignored.

#[path = "support/production_source.rs"]
mod production_source;
use production_source::test_item;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The two directories that make up the substrate, relative to the crate.
const CORE_DIR: &str = "src/sheet_core";
const ENGINE_DIR: &str = "src/spreadsheet";

/// Crate modules that are the substrate itself, so not a dependency on it.
const SUBSTRATE_MODULES: [&str; 2] = ["sheet_core", "spreadsheet"];

/// Host crates the engine must stay independent of. A mention of one counts
/// as a dependency, beside the `crate::` modules.
const HOST_CRATES: [&str; 5] = ["tauri", "tokio", "rusqlite", "duckdb", "reqwest"];

/// Everything outside the substrate that `src/spreadsheet/` production code
/// reaches today. Delete an entry when its last use goes; never add one
/// without a decision that the engine should depend on that layer.
const ENGINE_DEPENDENCIES: [&str; 9] = [
    "agent",        // script.rs runs Python through the agent's tool
    "calc",         // the calculation engine adapter (IronCalc)
    "chart_render", // chart rasterizing for previews
    "duckdb",       // the GlassWork store adapter's connection type
    "ooxml",        // format-neutral OOXML ZIP and XML helpers
    "storage",      // the model ledger and DuckDB projection
    "tauri",        // event emitters in mod.rs
    "tokio",        // script.rs moves blocking dumps off the runtime
    "utils",        // temp files and read-error wording
];

/// Host layers the engine touches in exactly one file. A second file fails.
const CONFINED_DEPENDENCIES: [(&str, &str); 3] = [
    ("agent", "src/spreadsheet/script.rs"),
    ("tauri", "src/spreadsheet/mod.rs"),
    ("tokio", "src/spreadsheet/script.rs"),
];

/// Every production `static` in the substrate and in the storage adapter it
/// stands on (`src/storage/spreadsheet_*.rs`), as `file::NAME`.
///
/// The first group is live state, which re-entrancy must move into an owned
/// context. The second is compiled patterns: immutable, listed only so that
/// one rule ("every static is here") needs no judgement.
const PROCESS_GLOBALS: [&str; 10] = [
    "src/spreadsheet/session.rs::SESSIONS",
    "src/storage/spreadsheet_access.rs::OWNERS",
    "src/storage/spreadsheet_model.rs::DUCKDB_CONNECTIONS",
    "src/storage/spreadsheet_model.rs::IMPORT_REVISIONS",
    "src/storage/spreadsheet_model.rs::MAP_CACHE",
    "src/storage/spreadsheet_model.rs::PROJECTION_RESTORE_LOCK",
    "src/spreadsheet/pdf_export.rs::A1",
    "src/spreadsheet/xlsx_import.rs::A1_REFERENCE",
    "src/spreadsheet/xlsx_import.rs::NAME_CHARACTER",
    "src/spreadsheet/xlsx_import.rs::WHOLE_AXIS_REFERENCE",
];

fn crate_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn relative(path: &Path) -> String {
    path.strip_prefix(crate_root())
        .expect("source is inside the crate")
        .to_string_lossy()
        .replace('\\', "/")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

/// Every `.rs` file under `directory`, sorted.
fn rust_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(next) = pending.pop() {
        let entries = fs::read_dir(&next)
            .unwrap_or_else(|error| panic!("could not list {}: {error}", next.display()));
        for entry in entries {
            let path = entry.expect("directory entry is readable").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// A source file split into what ships and what only tests compile.
struct Source {
    /// `(line number, code)` for each production line, comments removed.
    production: Vec<(usize, String)>,
    /// `(module name, #[path] override)` for each `#[cfg(test)] mod name;`.
    test_modules: Vec<(String, Option<String>)>,
}

fn parse_source(source: &str, file: &str) -> Source {
    let lines: Vec<&str> = source.lines().collect();
    let mut production = Vec::new();
    let mut test_modules = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim() == "#[cfg(test)]" {
            let item = test_item(&lines, index, file);
            test_modules.extend(item.module);
            index = item.last_line + 1;
            continue;
        }
        let code = lines[index].split("//").next().unwrap_or("");
        if !code.trim().is_empty() {
            production.push((index + 1, code.to_string()));
        }
        index += 1;
    }
    Source {
        production,
        test_modules,
    }
}

/// The directory in which `file` declares its child modules.
fn child_module_directory(file: &Path) -> PathBuf {
    let parent = file.parent().expect("source file has a parent");
    match file.file_stem().and_then(|stem| stem.to_str()) {
        Some("mod") | Some("lib") | Some("main") => parent.to_path_buf(),
        Some(stem) => parent.join(stem),
        None => parent.to_path_buf(),
    }
}

/// Production sources under the given crate-relative directories or files:
/// `(crate-relative path, production lines)`. Files that only a
/// `#[cfg(test)] mod` declaration reaches are left out.
fn production_sources(roots: &[PathBuf]) -> Vec<(String, Vec<(usize, String)>)> {
    let files: Vec<PathBuf> = roots
        .iter()
        .flat_map(|root| {
            if root.is_dir() {
                rust_files(root)
            } else {
                vec![root.clone()]
            }
        })
        .collect();
    assert!(!files.is_empty(), "no sources under {roots:?}");
    let mut parsed = Vec::new();
    let mut test_only: Vec<PathBuf> = Vec::new();
    for file in &files {
        let name = relative(file);
        let source = parse_source(&read(file), &name);
        for (module, path_override) in &source.test_modules {
            let candidates = match path_override {
                Some(path) => vec![file.parent().expect("has a parent").join(path)],
                None => {
                    let directory = child_module_directory(file);
                    vec![
                        directory.join(format!("{module}.rs")),
                        directory.join(module),
                    ]
                }
            };
            let found: Vec<PathBuf> = candidates
                .into_iter()
                .filter(|path| path.exists())
                .collect();
            assert!(
                !found.is_empty(),
                "{name}: could not find the file for `#[cfg(test)] mod {module};`"
            );
            test_only.extend(found);
        }
        parsed.push((file.clone(), name, source.production));
    }
    parsed
        .into_iter()
        .filter(|(file, _, _)| !test_only.iter().any(|test| file.starts_with(test)))
        .map(|(_, name, production)| (name, production))
        .collect()
}

fn is_identifier_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The identifier `code` holds at byte `start`.
fn identifier_at(code: &str, start: usize) -> &str {
    let rest = &code[start..];
    let end = rest
        .find(|character| !is_identifier_character(character))
        .unwrap_or(rest.len());
    &rest[..end]
}

/// Byte offsets just past each whole-word `needle` in `code`.
fn after_each(code: &str, needle: &str) -> Vec<usize> {
    code.match_indices(needle)
        .filter(|(at, _)| {
            !code[..*at]
                .chars()
                .next_back()
                .is_some_and(is_identifier_character)
        })
        .map(|(at, _)| at + needle.len())
        .collect()
}

/// How many `super::` steps leave the substrate from this file: one from
/// `spreadsheet/mod.rs`, two from `spreadsheet/apply.rs`, and so on.
fn supers_to_crate_root(file: &str) -> usize {
    let path = Path::new(file);
    let depth = path.components().count() - 1; // components below `src/`
    match path.file_stem().and_then(|stem| stem.to_str()) {
        Some("mod") => depth - 1,
        _ => depth,
    }
}

/// What one production line reaches outside the substrate: crate modules by
/// name, and host crates by name.
fn line_dependencies(code: &str, file: &str, line: usize) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut crate_paths = after_each(code, "crate::");
    // A `super::` chain long enough to reach the crate root is a `crate::`
    // path by another spelling.
    let chain = "super::".repeat(supers_to_crate_root(file));
    crate_paths.extend(after_each(code, &chain));
    for start in crate_paths {
        assert!(
            !code[start..].starts_with('{'),
            "{file}:{line}: `crate::{{…}}` hides which modules this imports; \
             write one `crate::module` path per module so the boundary lock can read it"
        );
        let module = identifier_at(code, start);
        if !module.is_empty() && module != "super" && !SUBSTRATE_MODULES.contains(&module) {
            found.insert(module.to_string());
        }
    }
    for host in HOST_CRATES {
        let mentioned = [format!("{host}::"), format!("{host}_")]
            .iter()
            .any(|needle| !after_each(code, needle).is_empty());
        if mentioned {
            found.insert(host.to_string());
        }
    }
    found
}

/// `(dependency, file)` for everything the directory's production code
/// reaches outside the substrate.
fn dependencies(directory: &str) -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for (file, lines) in production_sources(&[crate_root().join(directory)]) {
        for (line, code) in lines {
            for dependency in line_dependencies(&code, &file, line) {
                found.insert((dependency, file.clone()));
            }
        }
    }
    found
}

/// The name a line declares when it declares a `static`.
fn declared_static(code: &str) -> Option<&str> {
    let (visibility, rest) = code.trim().split_once("static ")?;
    // `pub(crate) static X`, never the lifetime in `-> &'static str`.
    let visibility = visibility.trim();
    let is_visibility = visibility.is_empty()
        || (visibility.starts_with("pub") && !visibility.contains(char::is_whitespace));
    if !is_visibility {
        return None;
    }
    let name = identifier_at(rest.strip_prefix("mut ").unwrap_or(rest), 0);
    (!name.is_empty()).then_some(name)
}

fn sorted(names: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    names.sort();
    names
}

#[test]
fn sheet_core_depends_on_nothing_in_the_crate_or_the_host() {
    let found = dependencies(CORE_DIR);
    assert!(
        found.is_empty(),
        "sheet_core is the layer `spreadsheet/` and `storage/` both stand on; \
         it may not reach the crate or a host crate, but does: {found:?}"
    );
}

#[test]
fn spreadsheet_engine_gains_no_new_dependency() {
    let found: BTreeSet<String> = dependencies(ENGINE_DIR)
        .into_iter()
        .map(|(dependency, _)| dependency)
        .collect();
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        sorted(&ENGINE_DEPENDENCIES),
        "src/spreadsheet reaches a different set of layers than ENGINE_DEPENDENCIES lists. \
         A new entry couples the future GlassSheet engine to GlassWork: pass the value in \
         from the caller instead. A missing entry means a dependency was removed: delete it \
         from the list."
    );
}

#[test]
fn host_layers_stay_confined_to_their_one_file() {
    let found = dependencies(ENGINE_DIR);
    for (dependency, only_file) in CONFINED_DEPENDENCIES {
        let files: Vec<&str> = found
            .iter()
            .filter(|(name, _)| name == dependency)
            .map(|(_, file)| file.as_str())
            .collect();
        assert_eq!(
            files,
            [only_file],
            "`{dependency}` is confined to {only_file}; keep host wiring there, or delete \
             the entry once that file no longer needs it"
        );
    }
}

#[test]
fn substrate_gains_no_new_process_global() {
    let storage = crate_root().join("src/storage");
    let mut roots = vec![crate_root().join(CORE_DIR), crate_root().join(ENGINE_DIR)];
    roots.extend(rust_files(&storage).into_iter().filter(|file| {
        file.parent() == Some(storage.as_path())
            && file
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("spreadsheet_"))
    }));
    let mut found = Vec::new();
    for (file, lines) in production_sources(&roots) {
        for (line, code) in lines {
            assert!(
                !code.contains("thread_local!") && !code.contains("lazy_static!"),
                "{file}:{line}: declare process state as a plain `static` so this lock lists it"
            );
            if let Some(name) = declared_static(&code) {
                found.push(format!("{file}::{name}"));
            }
        }
    }
    found.sort();
    assert_eq!(
        found,
        sorted(&PROCESS_GLOBALS),
        "the substrate's statics differ from PROCESS_GLOBALS. A new one makes the engine \
         harder to run twice in one process: own the state in the session or pass it in. \
         A missing one was removed: delete it from the list."
    );
}

// The locks above are only as good as the reader under them, so the reader
// is tested on its own against the shapes it must not be fooled by.

#[test]
fn reader_skips_test_items_and_comments() {
    let source = "\
use crate::calc::CalcEngine; // crate::agent in a comment
/// crate::commands in a doc comment
#[cfg(test)]
use crate::security::Sandbox;
#[cfg(test)]
pub(crate) fn fixture(
    path: &str,
) -> crate::llm::Client {
    let brace = '{';
    todo!()
}
static LIVE: u8 = 0;
pub fn name() -> &'static str {}
#[cfg(test)]
mod tests {
    static FIXTURE: u8 = 0;
    use crate::commands::run;
}
#[cfg(test)]
#[path = \"parity_tests.rs\"]
mod parity;
fn after() -> crate::storage::Db {}
";
    let parsed = parse_source(source, "src/spreadsheet/sample.rs");
    let mut reached = BTreeSet::new();
    let mut statics = Vec::new();
    for (line, code) in &parsed.production {
        reached.extend(line_dependencies(code, "src/spreadsheet/sample.rs", *line));
        statics.extend(declared_static(code));
    }
    assert_eq!(reached.into_iter().collect::<Vec<_>>(), ["calc", "storage"]);
    assert_eq!(statics, ["LIVE"]);
    assert_eq!(
        parsed.test_modules,
        [("parity".to_string(), Some("parity_tests.rs".to_string()))]
    );
}

#[test]
fn reader_sees_host_crates_and_super_paths_that_leave_the_substrate() {
    let reach = |code: &str, file: &str| -> Vec<String> {
        line_dependencies(code, file, 1).into_iter().collect()
    };
    assert_eq!(
        reach("use tauri::Emitter;", "src/spreadsheet/apply.rs"),
        ["tauri"]
    );
    assert_eq!(
        reach("tauri_plugin_fs::init()", "src/spreadsheet/apply.rs"),
        ["tauri"]
    );
    assert_eq!(
        reach(
            "let connection = duckdb::Connection::open_in_memory()?;",
            "src/spreadsheet/apply.rs"
        ),
        ["duckdb"]
    );
    // `super::super::` from a file module is the crate root.
    assert_eq!(
        reach(
            "use super::super::agent::Tool;",
            "src/spreadsheet/script.rs"
        ),
        ["agent"]
    );
    // One level deeper, the same chain is still inside the substrate.
    assert!(reach(
        "use super::super::export::receipt;",
        "src/spreadsheet/render/paint.rs"
    )
    .is_empty());
    assert!(reach("use super::apply::undo;", "src/spreadsheet/script.rs").is_empty());
    assert!(reach("crate::spreadsheet::ops::A1", "src/spreadsheet/script.rs").is_empty());
    // Not the `tauri` crate, and not a `crate::` path.
    assert!(reach(
        "let my_tauri_handle = mycrate::thing();",
        "src/spreadsheet/apply.rs"
    )
    .is_empty());
}

#[test]
#[should_panic(expected = "hides which modules")]
fn reader_refuses_a_grouped_crate_import() {
    line_dependencies(
        "use crate::{agent::Tool, calc::Engine};",
        "src/spreadsheet/x.rs",
        1,
    );
}
