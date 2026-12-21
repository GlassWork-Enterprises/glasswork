//! VENDOR LOCK: each vendored fork may differ from its upstream release
//! only where it says so.
//!
//! GlassWork vendors IronCalc and Calamine. The pdfium-render fork moved with
//! GlassPDF to packages/glasspdf/vendor/pdfium-render in pdf-09, and its
//! lock moved with it (packages/glasspdf/crates/glasspdf-core/tests/
//! vendor_lock.rs), so the SDK's own CI enforces it. That GlassWork links
//! that same fork is `contract_locks::pdfium_render_patch_points_at_one_fork`.
//!
//! The repository NOTICE and each fork's `PATCHES.md` promise a
//! MIT-licensed, *documented* fork. That promise drifted once: two IronCalc
//! engine patches landed with no file notice and no PATCHES.md entry while
//! both documents still claimed a single change. This lock derives the truth
//! from the bytes: it hashes every vendored file against the fork's
//! checked-in upstream manifest (`UPSTREAM-SHA256SUMS`) and fails when a
//! differing, added or removed file is not listed in PATCHES.md, when a
//! differing Rust source file lacks the fork's modification notice, or when
//! PATCHES.md lists a file that no longer differs.
//!
//! The native PDFium library is vendored by `scripts/vendor-pdfium.sh`,
//! which holds the only pin of its pdfium-binaries release; a second lock
//! keeps the attribution documents on that release.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const MANIFEST: &str = "UPSTREAM-SHA256SUMS";
const PATCH_LIST: &str = "PATCHES.md";

/// One vendored fork and the conventions its own files already use.
struct ForkSpec {
    /// Directory under the crate root, used in failure messages.
    name: &'static str,
    /// The published release `UPSTREAM-SHA256SUMS` records.
    upstream_version: &'static str,
    /// How every modified Rust source file of this fork begins.
    notice_prefix: &'static str,
    /// Measured from the published crate, so a truncated manifest fails.
    min_manifest_entries: usize,
}

impl ForkSpec {
    fn root(&self) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(self.name)
    }

    fn patch_heading(&self) -> String {
        format!("## Files that differ from {}", self.upstream_version)
    }
}

const IRONCALC: ForkSpec = ForkSpec {
    name: "vendor/ironcalc_base",
    upstream_version: "0.8.3",
    notice_prefix: "// This file has been modified by GlassWork Enterprises Inc. relative to",
    min_manifest_entries: 479,
};

#[test]
fn every_vendored_ironcalc_difference_is_listed_and_marked() {
    assert_fork_matches_its_patch_list(&IRONCALC);
}

#[test]
fn every_vendored_calamine_difference_is_listed_and_marked() {
    assert_fork_matches_its_patch_list(&ForkSpec {
        name: "vendor/calamine",
        upstream_version: "0.38.0",
        notice_prefix: "// This file has been modified by GlassWork Enterprises Inc. relative to",
        min_manifest_entries: 53,
    });
}

#[test]
fn every_vendored_chromium_fetcher_difference_is_listed_and_marked() {
    assert_fork_matches_its_patch_list(&ForkSpec {
        name: "vendor/chromiumoxide_fetcher",
        upstream_version: "0.9.1",
        notice_prefix: "// This file has been modified by GlassWork Enterprises Inc. relative to",
        min_manifest_entries: 26,
    });
}

fn assert_fork_matches_its_patch_list(spec: &ForkSpec) {
    let root = spec.root();
    let upstream = upstream_manifest(&root);
    assert!(
        upstream.len() >= spec.min_manifest_entries,
        "the {} upstream manifest looks truncated ({} entries, expected at least {})",
        spec.name,
        upstream.len(),
        spec.min_manifest_entries
    );
    let heading = spec.patch_heading();
    let drift = drift(
        &upstream,
        &fork_files(&root),
        &listed_patches(&root, &heading),
        spec.notice_prefix,
    );
    let (name, version, notice) = (spec.name, spec.upstream_version, spec.notice_prefix);
    assert!(
        drift.unlisted.is_empty(),
        "{name} files differ from upstream {version} but are not listed under \
         '{heading}' in {PATCH_LIST}: {:?}",
        drift.unlisted
    );
    assert!(
        drift.stale.is_empty(),
        "{name}/{PATCH_LIST} lists files that are identical to upstream {version}: {:?}",
        drift.stale
    );
    assert!(
        drift.unmarked.is_empty(),
        "modified {name} Rust sources must open with the fork's modification notice \
         ('{notice}' ... {PATCH_LIST}): {:?}",
        drift.unmarked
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
/// behind; each fork's `.gitignore` excludes both, and its manifest omits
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

fn upstream_manifest(root: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(root.join(MANIFEST))
        .expect("read the upstream manifest")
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

/// The lock itself, mutation-tested without editing either fork: every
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

/// `scripts/vendor-pdfium.sh` holds the only pin of the pdfium-binaries
/// release that ships. NOTICE and resources/pdfium/README.md name that
/// release for attribution, so a bumped pin with stale documents would
/// attribute a binary GlassWork does not ship; a workflow that named its
/// own release would be a second, unlocked pin.
#[test]
fn every_named_pdfium_release_is_the_vendor_scripts_pin() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("the repository root");
    let read = |path: &Path| {
        fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    };
    let script = "scripts/vendor-pdfium.sh";
    let pins = pdfium_releases(&read(&repo.join(script)));
    assert_eq!(
        pins.len(),
        1,
        "{script} must name exactly one pdfium-binaries release: {pins:?}"
    );
    let pin = pins.first().expect("one pin");
    for document in ["NOTICE", "resources/pdfium/README.md"] {
        let named = pdfium_releases(&read(&repo.join(document)));
        assert!(
            named.len() == 1 && named.contains(pin),
            "{document} must name the release {script} pins ({pin}) and no other: {named:?}"
        );
    }
    for entry in fs::read_dir(repo.join(".github/workflows")).expect("read the workflows") {
        let workflow = entry.expect("workflow entry").path();
        let named = pdfium_releases(&read(&workflow));
        assert!(
            named.is_empty(),
            "{} names a PDFium release {named:?}; only {script} pins it ({pin})",
            workflow.strip_prefix(&repo).unwrap_or(&workflow).display()
        );
    }
}

/// Every pdfium-binaries release tag in `text`, as `chromium/NNNN`,
/// whether written plainly or URL-encoded (`chromium%2FNNNN`).
fn pdfium_releases(text: &str) -> BTreeSet<String> {
    let mut releases = BTreeSet::new();
    for separator in ["chromium/", "chromium%2F", "chromium%2f"] {
        for (at, _) in text.match_indices(separator) {
            let build: String = text[at + separator.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if !build.is_empty() {
                releases.insert(format!("chromium/{build}"));
            }
        }
    }
    releases
}
