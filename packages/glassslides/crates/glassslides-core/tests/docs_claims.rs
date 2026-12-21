//! Docs claim locks. The package docs cite proof as `test:<name>`, a test
//! function in one of the workspace's crates, or `e2e:<title>`, a GlassWork browser test that
//! `apps/desktop/src-tauri/tests/slides_contract_locks.rs` checks. A matrix
//! cell under a **Tested** column cites one of those or says `unverified` or
//! `not run`, so a renamed or deleted test cannot leave a claim behind.
//!
//! Reads only files inside the package workspace (`docs/`, `README.md`,
//! `.github/workflows/ci.yml`), so the lock travels with the package.

use glassslides_core::SlidesDocument;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const REPORT: &[u8] = include_bytes!("../fixtures/slides/report.pptx");

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn workspace_root() -> PathBuf {
    crate_root().join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Every `.rs` file under `dir`, recursively.
fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source dir is readable") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

/// The name of every `#[test]` function in the workspace crates' sources
/// and integration tests that `cargo test` runs. Attributes on either side
/// of `#[test]` are skipped; a function carrying `#[ignore]` is left out,
/// since it is no proof of a claim.
fn crate_tests() -> BTreeSet<String> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(workspace_root().join("crates")).expect("crates dir is readable")
    {
        let crate_dir = entry.expect("dir entry").path();
        for dir in ["src", "tests"] {
            if crate_dir.join(dir).is_dir() {
                rust_files(&crate_dir.join(dir), &mut files);
            }
        }
    }
    let mut tests = BTreeSet::new();
    for file in files {
        let source = read(&file);
        let lines: Vec<&str> = source.lines().map(str::trim).collect();
        for (index, _) in lines
            .iter()
            .enumerate()
            .filter(|(_, line)| **line == "#[test]")
        {
            let before = lines[..index]
                .iter()
                .rev()
                .take_while(|line| line.starts_with("#["));
            let after = lines[index + 1..]
                .iter()
                .take_while(|line| line.starts_with("#["));
            if before
                .chain(after.clone())
                .any(|line| line.starts_with("#[ignore"))
            {
                continue;
            }
            let signature = lines[index + 1 + after.count()..]
                .first()
                .copied()
                .unwrap_or_default();
            let name = signature
                .strip_prefix("fn ")
                .and_then(|rest| rest.split('(').next())
                .unwrap_or_else(|| panic!("{}: #[test] before {signature:?}", file.display()));
            tests.insert(name.to_string());
        }
    }
    tests
}

/// Each `docs/*.md` file name with its text, in name order.
fn docs() -> Vec<(String, String)> {
    let mut docs: Vec<_> = std::fs::read_dir(workspace_root().join("docs"))
        .expect("docs dir is readable")
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, read(&path))
        })
        .collect();
    docs.sort();
    docs
}

/// The names `text` cites as `` `<prefix><name>` ``.
fn citations<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|span| span.strip_prefix(prefix))
        .collect()
}

/// Whether `text` cites a core test or a GlassWork browser test.
fn text_cites_proof(text: &str) -> bool {
    !citations(text, "test:").is_empty() || !citations(text, "e2e:").is_empty()
}

/// Cells of each Markdown table row in `text`, by table: the header row
/// first, the separator row left out.
fn tables(text: &str) -> Vec<Vec<Vec<String>>> {
    let mut tables: Vec<Vec<Vec<String>>> = Vec::new();
    let mut in_table = false;
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('|') {
            in_table = false;
            continue;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split('|')
            .map(|cell| cell.trim().to_string())
            .collect();
        if !in_table {
            tables.push(Vec::new());
            in_table = true;
        }
        let separator = cells
            .iter()
            .all(|cell| !cell.is_empty() && cell.chars().all(|c| matches!(c, '-' | ':')));
        if !separator {
            tables.last_mut().unwrap().push(cells);
        }
    }
    tables
}

#[test]
fn docs_claims_name_existing_tests() {
    let tests = crate_tests();
    let mut cited = 0;
    for (name, text) in docs() {
        for test in citations(&text, "test:") {
            assert!(
                tests.contains(test),
                "{name} cites test:{test}, which is not a #[test] fn in a glassslides crate"
            );
            cited += 1;
        }
    }
    // Guards the scan itself: compatibility.md alone cites hundreds.
    assert!(cited >= 100, "found only {cited} test citations");
}

#[test]
fn every_tested_cell_cites_proof_or_says_unverified() {
    let mut rows = 0;
    for (name, text) in docs() {
        for table in tables(&text) {
            let Some(column) = table[0].iter().position(|cell| cell == "Tested") else {
                continue;
            };
            for row in &table[1..] {
                let cell = row.get(column).map(String::as_str).unwrap_or_default();
                let cites = text_cites_proof(cell);
                let declines = cell.starts_with("unverified") || cell.starts_with("not run");
                assert!(
                    cites || declines,
                    "{name}: the Tested cell of {:?} cites no `test:` or `e2e:` and does not say unverified or not run: {cell:?}",
                    row[0]
                );
                rows += 1;
            }
        }
    }
    assert!(rows >= 50, "found only {rows} Tested rows");
}

#[test]
fn every_tested_compatibility_bullet_cites_a_test() {
    // compatibility.md's **Tested:** notes are proof for the matrix above
    // them; a note that cites nothing is a claim without one.
    let doc = read(&workspace_root().join("docs/compatibility.md"));
    let tested = doc
        .split("**Tested:**")
        .nth(1)
        .and_then(|rest| rest.split("\n**").next())
        .expect("compatibility.md has a **Tested:** section");
    let mut bullets = 0;
    for bullet in tested.split("\n- ").skip(1) {
        assert!(
            !citations(bullet, "test:").is_empty(),
            "a compatibility.md Tested note cites no test: {bullet}"
        );
        bullets += 1;
    }
    assert!(bullets >= 20, "found only {bullets} Tested notes");
}

#[test]
fn rendering_md_lists_every_capability_flag_with_its_value() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let flags = serde_json::to_value(&document.descriptor().capabilities).unwrap();
    let flags = flags.as_object().unwrap();
    let doc = read(&workspace_root().join("docs/rendering.md"));
    let table = tables(&doc)
        .into_iter()
        .find(|table| table[0].first().is_some_and(|cell| cell == "Flag"))
        .expect("rendering.md has a table headed Flag");
    let value = table[0]
        .iter()
        .position(|cell| cell == "Value")
        .expect("the Flag table has a Value column");
    let mut listed = BTreeSet::new();
    for row in &table[1..] {
        let flag = row[0].trim_matches('`');
        let actual = flags
            .get(flag)
            .unwrap_or_else(|| panic!("rendering.md lists {flag}, which is not a capability"));
        assert_eq!(
            row[value],
            format!("`{actual}`"),
            "rendering.md gives {flag} the wrong value"
        );
        listed.insert(flag.to_string());
    }
    let missing: Vec<_> = flags
        .keys()
        .filter(|flag| !listed.contains(*flag))
        .collect();
    assert!(
        missing.is_empty(),
        "rendering.md has no row for {missing:?}"
    );
}

#[test]
fn support_md_names_every_ci_platform() {
    let workflow = read(&workspace_root().join(".github/workflows/ci.yml"));
    let matrix = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("os: ["))
        .and_then(|rest| rest.strip_suffix(']'))
        .expect("ci.yml has an os matrix");
    let support = read(&workspace_root().join("docs/support.md"));
    for os in matrix.split(',').map(str::trim) {
        assert!(
            support.contains(&format!("`{os}`")),
            "support.md does not name the CI platform {os}"
        );
    }
}

#[test]
fn readme_links_every_doc() {
    let readme = read(&workspace_root().join("README.md"));
    for (name, _) in docs() {
        assert!(
            readme.contains(&format!("(docs/{name})")),
            "README.md does not link docs/{name}"
        );
    }
}
