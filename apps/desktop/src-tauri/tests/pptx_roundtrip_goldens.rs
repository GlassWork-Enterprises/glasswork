//! PPTX round-trip goldens: the XLSX zip-surgery fidelity pattern from
//! `roundtrip_goldens.rs`, ported to presentations through
//! `glasswork_lib::glass_slides` (backed by `glass_opc::save_patched`, the
//! same untouched-part byte-identity mechanism the DOCX harness uses).
//!
//! Two passes over every deck (`.pptx`, `.pptm` or `.potx`) in
//! `fixtures/slides/` (plus the gitignored `fixtures/slides/private/` for
//! confidential donors, same convention as the XLSX
//! `fixtures/roundtrip/private/`):
//!
//! 1. **Unedited open**: `SlidesDocument::open` must hand back the source
//!    bytes untouched. D0 preservation on the read path.
//! 2. **One typed edit**: apply a single membership-neutral typed operation
//!    (`SetText` on an editable text shape — it rewrites one slide part's
//!    text only, never adds or removes package parts) and assert, via the
//!    edit receipt's own preservation report, that every untouched OPC part
//!    is byte-identical, nothing was added or removed, exactly the edited
//!    slide part was patched, verification passed, and the reopened output
//!    shows the new text. A deck with no editable text shape skips this
//!    pass only when `NO_EDITABLE_TEXT` names it with the reason, and a deck
//!    named there must still have none.
//!
//! Hermetic: committed fixtures only, no network, no clock, and — unless
//! `GLASSWORK_EVAL_EXPORT_DIR` is set — no writes. Setting it drops each
//! edited output in `$GLASSWORK_EVAL_EXPORT_DIR/eval-pptx-roundtrip/` for
//! offline diffing, the opt-in shape the XLSX harness uses for
//! `SL2_DEBUG_DIR`.

use glasswork_lib::glass_slides::{SlidesDocument, SlidesOperation, SlidesTransaction};
use std::fs;
use std::path::{Path, PathBuf};

/// Committed decks whose slides hold no text `SetText` can rewrite, and why;
/// pass 2 skips them. Private decks are never listed: one without editable
/// text fails, so a reader regression cannot pass as a skip.
const NO_EDITABLE_TEXT: [(&str, &str); 1] = [(
    "ole-smartart.pptx",
    "its only slide holds a SmartArt diagram and an OLE object, both retained read-only",
)];

const DECK_EXTENSIONS: [&str; 3] = ["pptx", "pptm", "potx"];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides")
}

/// Opt-in export dir for offline diffing, mirroring the XLSX harness's
/// `SL2_DEBUG_DIR` (`roundtrip_goldens.rs`). Opt-in matters twice: nothing
/// here is asserted, so an unconditional write made every `cargo test` emit
/// files nobody asked for, and the old path (`CARGO_MANIFEST_DIR/target/`)
/// is NOT the build dir when `CARGO_TARGET_DIR` points at the shared cargo
/// cache, so it materialized a stray tree next to the crate.
fn exports_dir() -> Option<PathBuf> {
    let dir =
        PathBuf::from(std::env::var_os("GLASSWORK_EVAL_EXPORT_DIR")?).join("eval-pptx-roundtrip");
    fs::create_dir_all(&dir).expect("create pptx roundtrip export dir");
    Some(dir)
}

/// Export name for a fixture: its path relative to the corpus root, with
/// separators folded. Keying on the file stem alone silently overwrote one
/// sub-corpus's export with another's when two fixtures shared a name.
fn export_name(path: &Path) -> String {
    path.strip_prefix(fixture_dir())
        .unwrap_or(path)
        .to_string_lossy()
        .replace(['/', '\\'], "_")
}

/// Donated corpus: every deck in the slides fixture dir plus the
/// gitignored `private/` sub-corpus, sorted for deterministic run order.
fn corpus_decks() -> Vec<PathBuf> {
    let root = fixture_dir();
    let mut decks = Vec::new();
    let mut scan = |dir: &Path| {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut names: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| DECK_EXTENSIONS.iter().any(|deck| ext == *deck))
            })
            .collect();
        names.sort();
        decks.extend(names);
    };
    scan(&root);
    scan(&root.join("private"));
    decks
}

fn read_source(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn unedited_open_preserves_source_bytes() {
    let decks = corpus_decks();
    assert!(
        !decks.is_empty(),
        "pptx roundtrip corpus is empty under {}",
        fixture_dir().display()
    );
    for path in &decks {
        let source = read_source(path);
        let doc = SlidesDocument::open(source.clone())
            .unwrap_or_else(|error| panic!("open {}: {error}", path.display()));
        assert_eq!(
            doc.source_bytes(),
            source.as_slice(),
            "unedited open mutated bytes of {}",
            path.display()
        );
        let _ = doc.descriptor();
    }
}

#[test]
fn single_typed_edit_preserves_untouched_parts() {
    let decks = corpus_decks();
    assert!(
        !decks.is_empty(),
        "pptx roundtrip corpus is empty under {}",
        fixture_dir().display()
    );
    let exports = exports_dir();
    let mut skipped = Vec::new();
    for path in &decks {
        let source = read_source(path);
        let doc = SlidesDocument::open(source.clone())
            .unwrap_or_else(|error| panic!("open {}: {error}", path.display()));

        // Membership-neutral probe: first editable text shape, text
        // rewritten in place. No part may be added/removed.
        let target = doc
            .descriptor()
            .slides
            .iter()
            .flat_map(|slide| slide.shapes.iter())
            .find(|shape| shape.kind == "text" && shape.editable_text);
        let skip = NO_EDITABLE_TEXT
            .iter()
            .find(|(name, _)| path == &fixture_dir().join(name));
        let target = match (target, skip) {
            (Some(target), None) => target,
            (None, Some((name, reason))) => {
                eprintln!("pass 2 skips {name}: {reason}");
                skipped.push(*name);
                continue;
            }
            (None, None) => panic!("no editable text shape in {}", path.display()),
            (Some(_), Some((name, _))) => {
                panic!("{name} has editable text; remove it from NO_EDITABLE_TEXT")
            }
        };
        let probe_text = format!("{} [eval-probe]", target.text().trim_end());
        let transaction = SlidesTransaction {
            base_revision: doc.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: target.anchor.clone(),
                text: probe_text,
            }],
        };
        let (edited, receipt) = doc
            .apply(&transaction)
            .unwrap_or_else(|error| panic!("apply on {}: {error}", path.display()));

        let preservation = &receipt.preservation;
        assert!(
            preservation.untouched_parts_byte_identical,
            "untouched parts changed in {}: {:?}",
            path.display(),
            preservation.mismatched_parts
        );
        assert!(
            preservation.parts_added.is_empty(),
            "parts added in {}: {:?}",
            path.display(),
            preservation.parts_added
        );
        assert!(
            preservation.parts_removed.is_empty(),
            "parts removed in {}: {:?}",
            path.display(),
            preservation.parts_removed
        );
        assert_eq!(
            preservation.parts_patched,
            vec![target.anchor.part.clone()],
            "expected exactly the edited slide part patched in {}",
            path.display()
        );

        assert!(
            receipt.verification.passed,
            "post-state verification failed in {}: {:?}",
            path.display(),
            receipt.verification.checks
        );

        // Reopen the exported bytes independently and check the probe text.
        let exported = edited.source_bytes().to_vec();
        let reopened = SlidesDocument::open(exported.clone())
            .unwrap_or_else(|error| panic!("reopen edited {}: {error}", path.display()));
        assert!(
            reopened
                .plain_text()
                .map(|text| text.contains("[eval-probe]"))
                .unwrap_or(false),
            "probe text missing after reopen of {}",
            path.display()
        );

        if let Some(exports) = exports.as_ref() {
            fs::write(
                exports.join(format!("{}.edited.pptx", export_name(path))),
                &exported,
            )
            .unwrap_or_else(|error| panic!("write export for {}: {error}", path.display()));
        }
    }
    let listed: Vec<&str> = NO_EDITABLE_TEXT.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        skipped, listed,
        "a deck NO_EDITABLE_TEXT names is not in the corpus"
    );
}
