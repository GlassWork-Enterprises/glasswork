//! Native PowerPoint bundle locks. The committed bundle
//! (`native-powerpoint/bundle`) is what someone opens in PowerPoint, so it
//! must be what today's engine writes: an edit that changes a bundled
//! output's bytes regenerates the bundle in the same change. And every file
//! the manifest lists needs its row in `docs/native-powerpoint.md`, the
//! instructions that travel with the bundle.

#[path = "../examples/native_bundle/cases.rs"]
mod cases;

use std::collections::{BTreeMap, BTreeSet};

const MANIFEST: &str = "source-manifest.json";
const REGENERATE: &str =
    "regenerate it from packages/glassslides: cargo run --locked -p glassslides-core --example native_bundle";

fn read(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The committed manifest's `file` -> `expected`, failing on a repeat.
fn committed_manifest() -> BTreeMap<String, String> {
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(&read(&cases::repository_bundle().join(MANIFEST))).unwrap();
    let mut manifest = BTreeMap::new();
    for entry in entries {
        let file = entry["file"].as_str().unwrap().to_owned();
        let expected = entry["expected"].as_str().unwrap_or_default().to_owned();
        assert!(
            manifest.insert(file.clone(), expected).is_none(),
            "{MANIFEST} lists {file} twice"
        );
    }
    manifest
}

#[test]
fn bundle_is_current() {
    let committed = cases::repository_bundle();
    let files = cases::all();
    let mut stale = Vec::new();
    for file in &files {
        match std::fs::read(committed.join(file.name)) {
            Ok(bytes) if bytes == file.bytes => {}
            Ok(_) => stale.push(format!("{} differs from what the engine writes", file.name)),
            Err(error) => stale.push(format!("{} is missing: {error}", file.name)),
        }
    }
    let generated: BTreeSet<&str> = files
        .iter()
        .map(|file| file.name)
        .chain([MANIFEST])
        .collect();
    for entry in std::fs::read_dir(&committed).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        // A dotfile (Finder's gitignored `.DS_Store`) is never committed.
        if !name.starts_with('.') && !generated.contains(name.as_str()) {
            stale.push(format!("{name} is not generated"));
        }
    }
    // Parsed, so a checkout that rewrites line endings still compares.
    let manifest = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
    if manifest(&read(&committed.join(MANIFEST))) != manifest(&cases::manifest_json(&files)) {
        stale.push(format!(
            "{MANIFEST} differs from the generated names, SHA-256s and expectations"
        ));
    }
    assert!(
        stale.is_empty(),
        "native-powerpoint/bundle is stale; {REGENERATE}\n{stale:#?}"
    );
}

/// The native checklist's table gives every bundle file's expected
/// observation word for word as the manifest does, and its checklist has one
/// macOS row and one Windows row naming each file, and no row naming a file
/// the bundle does not hold.
#[test]
fn every_bundle_file_has_its_doc_row_and_checklist_rows() {
    let doc = read(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/native-powerpoint.md"),
    );
    let manifest = committed_manifest();
    let mut table = BTreeMap::new();
    let mut checklist: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for line in doc.lines() {
        if let Some(row) = line.strip_prefix("| `") {
            let (file, rest) = row.split_once('`').unwrap();
            let expected = rest
                .strip_prefix(" | ")
                .and_then(|cell| cell.strip_suffix(" |"))
                .unwrap_or_else(|| panic!("malformed table row: {line}"));
            assert!(
                table.insert(file, expected).is_none(),
                "the table lists {file} twice"
            );
        } else if line.starts_with("- [") {
            for platform in ["macOS", "Windows"] {
                if let Some((_, rest)) = line.split_once(&format!("{platform}: `")) {
                    let file = rest.split_once('`').unwrap().0;
                    *checklist.entry((platform, file)).or_default() += 1;
                }
            }
        }
    }
    let files: BTreeSet<&str> = table
        .keys()
        .copied()
        .chain(manifest.keys().map(String::as_str))
        .collect();
    let differing: Vec<&str> = files
        .into_iter()
        .filter(|file| table.get(file).copied() != manifest.get(*file).map(String::as_str))
        .collect();
    assert!(
        differing.is_empty(),
        "docs/native-powerpoint.md's table must give each manifest file's `expected` word for \
         word, and only those files; these differ or are missing on one side: {differing:?}"
    );
    for platform in ["macOS", "Windows"] {
        for file in manifest.keys() {
            assert_eq!(
                checklist.get(&(platform, file.as_str())),
                Some(&1),
                "docs/native-powerpoint.md needs one {platform} checklist row naming `{file}`"
            );
        }
    }
    for (platform, file) in checklist.keys() {
        assert!(
            manifest.contains_key(*file),
            "a {platform} checklist row names `{file}`, which the bundle does not hold"
        );
    }
}
