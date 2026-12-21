//! VENDOR LOCK: the pdfium-render fork (`vendor/pdfium-render` at this
//! workspace's root) may differ from the published 0.9.1 crate only where
//! its PATCHES.md says so.
//!
//! The fork's PATCHES.md and the repository NOTICE promise an MIT-licensed,
//! *documented* fork. This lock derives the truth from the bytes: it hashes
//! every vendored file against the fork's checked-in upstream manifest
//! (`UPSTREAM-SHA256SUMS`) and fails when a differing, added or removed file
//! is not listed in PATCHES.md, when a differing Rust source file lacks the
//! fork's modification notice, or when PATCHES.md lists a file that no longer
//! differs. It moved here with the fork (pdf-09), so this workspace's own CI
//! enforces it; GlassWork's `tests/vendor_locks.rs` keeps the same machinery
//! for its IronCalc fork. It also ties the upstream pull-request drafts
//! (`upstream/`) to the fork sources they were cut from.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const MANIFEST: &str = "UPSTREAM-SHA256SUMS";
const PATCH_LIST: &str = "PATCHES.md";
const UPSTREAM_VERSION: &str = "0.9.1";
/// How every modified Rust source file of the fork begins.
const NOTICE_PREFIX: &str = "// GlassWork patch:";
/// Measured from the published crate, so a truncated manifest fails.
const MIN_MANIFEST_ENTRIES: usize = 697;
/// The upstream pull-request drafts, and the fork state they were cut from.
const DRAFTS: &str = "upstream";
const DRAFT_GUIDE: &str = "upstream/UPSTREAMING.md";
const DRAFTED_FROM: &str = "upstream/DRAFTED-FROM-SHA256SUMS";

fn fork_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/pdfium-render")
}

#[test]
fn every_vendored_pdfium_render_difference_is_listed_and_marked() {
    let root = fork_root();
    let upstream = sha256_manifest(&root.join(MANIFEST));
    assert!(
        upstream.len() >= MIN_MANIFEST_ENTRIES,
        "the upstream manifest looks truncated ({} entries, expected at least \
         {MIN_MANIFEST_ENTRIES})",
        upstream.len()
    );
    let heading = format!("## Files that differ from {UPSTREAM_VERSION}");
    let drift = drift(
        &upstream,
        &fork_files(&root),
        &listed_patches(&root, &heading),
        NOTICE_PREFIX,
    );
    assert!(
        drift.unlisted.is_empty(),
        "pdfium-render files differ from upstream {UPSTREAM_VERSION} but are not listed \
         under '{heading}' in {PATCH_LIST}: {:?}",
        drift.unlisted
    );
    assert!(
        drift.stale.is_empty(),
        "{PATCH_LIST} lists files that are identical to upstream {UPSTREAM_VERSION}: {:?}",
        drift.stale
    );
    assert!(
        drift.unmarked.is_empty(),
        "modified pdfium-render Rust sources must open with the fork's modification notice \
         ('{NOTICE_PREFIX}' ... {PATCH_LIST}): {:?}",
        drift.unmarked
    );
}

/// The upstream drafts copy the fork's Rust changes, so nothing else keeps
/// them current. This fails when a patched fork source changes, or another
/// one starts to differ from upstream, without `DRAFTED-FROM-SHA256SUMS`
/// being regenerated, which UPSTREAMING.md ties to re-cutting the drafts. It
/// also holds one numbered draft, with its pull-request text, per change
/// PATCHES.md lists.
#[test]
fn upstream_drafts_match_the_fork_and_its_change_list() {
    let root = fork_root();
    let upstream = sha256_manifest(&root.join(MANIFEST));
    let patched: BTreeMap<String, String> = fork_files(&root)
        .into_iter()
        .filter(|(path, _)| path.ends_with(".rs"))
        .map(|(path, bytes)| (path, sha256_hex(&bytes)))
        .filter(|(path, hash)| upstream.get(path) != Some(hash))
        .collect();
    assert_eq!(
        patched,
        sha256_manifest(&root.join(DRAFTED_FROM)),
        "the fork's patched Rust sources (left) are not the ones the upstream drafts were \
         cut from ({DRAFTED_FROM}, right): re-cut the drafts as {DRAFT_GUIDE} says, re-run \
         their check, then regenerate that file"
    );

    let patch_list = fs::read_to_string(root.join(PATCH_LIST)).expect("read PATCHES.md");
    let changes = patch_list
        .split("\n## ")
        .next()
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("- `"))
        .count();
    let expected: Vec<String> = (1..=changes).map(|n| format!("{n:04}")).collect();
    let mut drafts: Vec<String> = fs::read_dir(root.join(DRAFTS))
        .expect("read the drafts directory")
        .map(|entry| {
            entry
                .expect("drafts entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".patch"))
        .map(|name| name.split('-').next().unwrap_or_default().to_string())
        .collect();
    drafts.sort();
    assert_eq!(
        drafts, expected,
        "{PATCH_LIST} lists {changes} changes before its first section; {DRAFTS}/ must hold \
         one NNNN-*.patch per change, numbered from 0001"
    );
    let guide = fs::read_to_string(root.join(DRAFT_GUIDE)).expect("read UPSTREAMING.md");
    let headed: Vec<String> = guide
        .lines()
        .filter_map(|line| line.strip_prefix("### "))
        .filter_map(|line| line.split_once(':'))
        .map(|(number, _)| number.to_string())
        .collect();
    assert_eq!(
        headed, expected,
        "{DRAFT_GUIDE} must carry one '### NNNN:' pull-request text per draft, in order"
    );
}

/// How a fork disagrees with its patch list.
#[derive(Debug, Default, PartialEq)]
struct Drift {
    /// Differs from, was added to, or was removed from upstream, but is not listed.
    unlisted: Vec<String>,
    /// Listed, but identical to upstream.
    stale: Vec<String>,
    /// A differing Rust source whose leading `//` block does not start with
    /// the notice or never names PATCHES.md.
    unmarked: Vec<String>,
}

fn drift(
    upstream: &BTreeMap<String, String>,
    fork: &BTreeMap<String, Vec<u8>>,
    listed: &BTreeSet<String>,
    notice_prefix: &str,
) -> Drift {
    let mut differing = BTreeSet::new();
    for (path, bytes) in fork {
        if upstream.get(path) != Some(&sha256_hex(bytes)) {
            differing.insert(path.clone());
        }
    }
    for path in upstream.keys() {
        if !fork.contains_key(path) {
            differing.insert(path.clone());
        }
    }
    let unmarked = differing
        .iter()
        .filter(|path| path.ends_with(".rs"))
        .filter(|path| {
            fork.get(*path).is_some_and(|bytes| {
                let text = String::from_utf8_lossy(bytes);
                let notice: String = text
                    .lines()
                    .take_while(|line| line.starts_with("//"))
                    .collect::<Vec<_>>()
                    .join("\n");
                !notice.starts_with(notice_prefix) || !notice.contains(PATCH_LIST)
            })
        })
        .cloned()
        .collect();
    Drift {
        unlisted: differing.difference(listed).cloned().collect(),
        stale: listed.difference(&differing).cloned().collect(),
        unmarked,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Every file of the fork, relative to its root. `target/` and the root
/// `Cargo.lock` are what a local `cargo test` inside the fork leaves
/// behind; the fork's `.gitignore` excludes both, and its manifest omits
/// them.
fn fork_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("read vendored directory") {
            let path = entry.expect("vendored directory entry").path();
            let relative = path
                .strip_prefix(root)
                .expect("inside the fork")
                .to_string_lossy()
                .replace('\\', "/");
            if relative == "target" || relative == "Cargo.lock" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(relative, fs::read(&path).expect("read vendored file"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// A `shasum -a 256` listing: `<hash>  <path>` lines, `#` comments.
fn sha256_manifest(file: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(file)
        .unwrap_or_else(|error| panic!("read {}: {error}", file.display()))
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (hash, path) = line
                .split_once("  ")
                .unwrap_or_else(|| panic!("malformed manifest line: {line}"));
            (path.to_string(), hash.to_string())
        })
        .collect()
}

/// Backticked paths on the bullet lines of PATCHES.md's file list.
fn listed_patches(root: &Path, heading: &str) -> BTreeSet<String> {
    let patches = fs::read_to_string(root.join(PATCH_LIST)).expect("read PATCHES.md");
    let section = patches
        .split_once(heading)
        .unwrap_or_else(|| panic!("{PATCH_LIST} must have a '{heading}' section"))
        .1;
    let section = section.split("\n## ").next().unwrap_or(section);
    section
        .lines()
        .filter_map(|line| line.strip_prefix("- `"))
        .filter_map(|line| line.split_once('`'))
        .map(|(path, _)| path.to_string())
        .collect()
}

/// The lock itself, mutation-tested without editing the fork: every
/// failure class is produced from synthetic maps, and a correct fork yields
/// no drift.
#[test]
fn drift_reports_unlisted_stale_unmarked_and_removed_files() {
    const NOTICE: &str = "// Fork notice:";
    fn set(fork: &mut BTreeMap<String, Vec<u8>>, path: &str, text: &str) {
        fork.insert(path.to_string(), text.as_bytes().to_vec());
    }
    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|path| path.to_string()).collect()
    }
    let upstream_text = [
        ("same.rs", "fn same() {}\n"),
        ("patched.rs", "fn patched() {}\n"),
        ("unlisted.rs", "fn unlisted() {}\n"),
        ("stale.rs", "fn stale() {}\n"),
        ("unmarked.rs", "fn unmarked() {}\n"),
        ("no-patch-list.rs", "fn no_patch_list() {}\n"),
        ("wrong-notice.rs", "fn wrong_notice() {}\n"),
        ("pruned.yml", "on: push\n"),
        ("removed.rs", "fn removed() {}\n"),
        ("Cargo.toml", "license = \"MIT OR Apache-2.0\"\n"),
    ];
    let upstream: BTreeMap<String, String> = upstream_text
        .iter()
        .map(|(path, text)| (path.to_string(), sha256_hex(text.as_bytes())))
        .collect();
    let mut fork = BTreeMap::new();
    for (path, text) in upstream_text {
        if !matches!(path, "pruned.yml" | "removed.rs") {
            set(&mut fork, path, text);
        }
    }
    set(
        &mut fork,
        "patched.rs",
        "// Fork notice: one added fn.\n// See PATCHES.md.\nfn patched() {}\nfn added() {}\n",
    );
    set(
        &mut fork,
        "unlisted.rs",
        "// Fork notice: see PATCHES.md.\nfn unlisted() { changed() }\n",
    );
    set(&mut fork, "unmarked.rs", "fn unmarked() { changed() }\n");
    set(
        &mut fork,
        "no-patch-list.rs",
        "// Fork notice: an added fn, documented nowhere.\nfn no_patch_list() {}\nfn x() {}\n",
    );
    set(
        &mut fork,
        "wrong-notice.rs",
        "// Another note first.\n// Fork notice: see PATCHES.md.\nfn wrong_notice() {}\nfn x() {}\n",
    );
    set(&mut fork, "Cargo.toml", "license = \"MIT\"\n");
    set(&mut fork, "added.md", "# Added by the fork\n");

    let complete: BTreeSet<String> = paths(&[
        "patched.rs",
        "unlisted.rs",
        "unmarked.rs",
        "no-patch-list.rs",
        "wrong-notice.rs",
        "pruned.yml",
        "removed.rs",
        "Cargo.toml",
        "added.md",
    ])
    .into_iter()
    .collect();
    assert_eq!(
        drift(&upstream, &fork, &complete, NOTICE),
        Drift {
            unmarked: paths(&["no-patch-list.rs", "unmarked.rs", "wrong-notice.rs"]),
            ..Drift::default()
        },
        "a complete list still requires the fork's notice and its PATCHES.md pointer"
    );

    let partial: BTreeSet<String> = paths(&["patched.rs", "stale.rs", "unmarked.rs", "pruned.yml"])
        .into_iter()
        .collect();
    assert_eq!(
        drift(&upstream, &fork, &partial, NOTICE),
        Drift {
            unlisted: paths(&[
                "Cargo.toml",
                "added.md",
                "no-patch-list.rs",
                "removed.rs",
                "unlisted.rs",
                "wrong-notice.rs",
            ]),
            stale: paths(&["stale.rs"]),
            unmarked: paths(&["no-patch-list.rs", "unmarked.rs", "wrong-notice.rs"]),
        },
        "changed, added and removed files must be listed; identical ones must not"
    );

    set(
        &mut fork,
        "unmarked.rs",
        "// Fork notice: see PATCHES.md.\nfn unmarked() { changed() }\n",
    );
    set(
        &mut fork,
        "no-patch-list.rs",
        "// Fork notice: see PATCHES.md.\nfn no_patch_list() {}\nfn x() {}\n",
    );
    set(
        &mut fork,
        "wrong-notice.rs",
        "// Fork notice: see PATCHES.md.\nfn wrong_notice() {}\nfn x() {}\n",
    );
    assert_eq!(
        drift(&upstream, &fork, &complete, NOTICE),
        Drift::default(),
        "a fully listed and marked fork has no drift"
    );
}
