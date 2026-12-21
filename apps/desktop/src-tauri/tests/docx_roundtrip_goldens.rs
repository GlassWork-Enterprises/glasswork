//! DOCX round-trip goldens: the XLSX zip-surgery fidelity pattern from
//! `roundtrip_goldens.rs`, ported to Word documents through `glassdocx-core`.
//!
//! Two passes over every donated document in `fixtures/docx/` (plus the
//! gitignored `fixtures/docx/private/` for confidential donors, same
//! convention as the XLSX `fixtures/roundtrip/private/`):
//!
//! 1. **Unedited open**: `DocxDocument::open` must hand back the source bytes
//!    untouched (`source_bytes()` is documented as "the exact bytes this
//!    handle was opened from"). This is the D0 preservation property: no
//!    parse/reserialize may happen on the read path.
//! 2. **One typed edit**: apply a single membership-neutral typed operation
//!    (`SetParagraphText` on a main-document paragraph, or `InsertText` at
//!    its start when it holds a complex field — each rewrites text only,
//!    never adds or removes package parts) and assert, via the edit
//!    receipt's own [`PreservationReport`], that every untouched OPC part is
//!    byte-identical, nothing was added or removed, exactly the edited part
//!    was patched, and the reopened output shows the new text.
//!
//! Hermetic: committed fixtures only, no network, no clock, and — unless
//! `GLASSWORK_EVAL_EXPORT_DIR` is set — no writes. Setting it drops each
//! edited output in `$GLASSWORK_EVAL_EXPORT_DIR/eval-docx-roundtrip/` for
//! offline diffing, the opt-in shape the XLSX harness uses for
//! `SL2_DEBUG_DIR`.

use glassdocx_core::{DocxDocument, DocxFieldForm, DocxOperation, DocxPartKind, DocxTransaction};
use std::fs;
use std::path::{Path, PathBuf};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx")
}

/// Opt-in export dir for offline diffing, mirroring the XLSX harness's
/// `SL2_DEBUG_DIR` (`roundtrip_goldens.rs`). Opt-in matters twice: nothing
/// here is asserted, so an unconditional write made every `cargo test` emit
/// files nobody asked for, and the old path (`CARGO_MANIFEST_DIR/target/`)
/// is NOT the build dir when `CARGO_TARGET_DIR` points at the shared cargo
/// cache, so it materialized a stray tree next to the crate.
fn exports_dir() -> Option<PathBuf> {
    let dir =
        PathBuf::from(std::env::var_os("GLASSWORK_EVAL_EXPORT_DIR")?).join("eval-docx-roundtrip");
    fs::create_dir_all(&dir).expect("create docx roundtrip export dir");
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

/// Donated corpus: top-level `.docx`/`.docm` files plus the native-Word
/// sub-corpus, sorted for deterministic run order. `upstream/` (third-party
/// Apache POI fixtures) and `private/` are scanned too when present — the
/// private dir is gitignored, so CI only ever sees committed files.
fn corpus_documents() -> Vec<PathBuf> {
    let root = fixture_dir();
    let mut docs = Vec::new();
    let mut scan = |dir: &Path| {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut names: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext == "docx" || ext == "docm")
            })
            .collect();
        names.sort();
        docs.extend(names);
    };
    scan(&root);
    for sub in ["native-word", "upstream", "private"] {
        scan(&root.join(sub));
    }
    docs
}

fn read_source(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn unedited_open_preserves_source_bytes() {
    let docs = corpus_documents();
    assert!(
        !docs.is_empty(),
        "docx roundtrip corpus is empty under {}",
        fixture_dir().display()
    );
    for path in &docs {
        let source = read_source(path);
        let doc = DocxDocument::open(source.clone())
            .unwrap_or_else(|error| panic!("open {}: {error}", path.display()));
        assert_eq!(
            doc.source_bytes(),
            source.as_slice(),
            "unedited open mutated bytes of {}",
            path.display()
        );
        // The descriptor must parse: paragraphs were extracted from the
        // retained package without disturbing it.
        let _ = doc.descriptor();
    }
}

#[test]
fn single_typed_edit_preserves_untouched_parts() {
    let docs = corpus_documents();
    assert!(
        !docs.is_empty(),
        "docx roundtrip corpus is empty under {}",
        fixture_dir().display()
    );
    let exports = exports_dir();
    for path in &docs {
        let source = read_source(path);
        let doc = DocxDocument::open(source.clone())
            .unwrap_or_else(|error| panic!("open {}: {error}", path.display()));

        // Membership-neutral probe: the last non-empty main-document
        // paragraph, text rewritten in place. No part may be added/removed.
        let target = doc
            .descriptor()
            .paragraphs
            .iter()
            .rev()
            .find(|paragraph| {
                paragraph.part_kind == DocxPartKind::MainDocument
                    && !paragraph.text.trim().is_empty()
            })
            .unwrap_or_else(|| panic!("no editable main-document paragraph in {}", path.display()));
        // A rewrite refuses a paragraph holding a complex field (it would
        // destroy the field; Word's `native-word/field-tracked-accepted.docx`
        // is one such paragraph), so there the probe types at its start,
        // outside the field; a caret edit needs `base_revision`.
        let holds_complex_field = doc
            .fields()
            .unwrap_or_else(|error| panic!("fields of {}: {error}", path.display()))
            .iter()
            .any(|field| {
                field.form == DocxFieldForm::Complex && field.paragraph_ordinal == target.ordinal
            });
        let (base_revision, edit) = if holds_complex_field {
            (
                Some(doc.revision().clone()),
                DocxOperation::InsertText {
                    anchor: target.anchor.clone(),
                    offset: 0,
                    text: "[eval-probe] ".into(),
                    after_objects: None,
                },
            )
        } else {
            (
                None,
                DocxOperation::SetParagraphText {
                    anchor: target.anchor.clone(),
                    text: format!("{} [eval-probe]", target.text.trim_end()),
                },
            )
        };
        let transaction = DocxTransaction {
            base_revision,
            track_changes: false,
            author: None,
            date: None,
            edits: vec![edit],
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
            "expected exactly the edited part patched in {}",
            path.display()
        );

        // The receipt's per-step verification must confirm the post-state.
        assert!(
            receipt.steps.iter().all(|step| step.verified),
            "unverified edit step in {}: {:?}",
            path.display(),
            receipt.steps
        );

        // Reopen the exported bytes independently and check the probe text.
        let exported = edited.source_bytes().to_vec();
        let reopened = DocxDocument::open(exported.clone())
            .unwrap_or_else(|error| panic!("reopen edited {}: {error}", path.display()));
        assert!(
            reopened.plain_text().contains("[eval-probe]"),
            "probe text missing after reopen of {}",
            path.display()
        );

        if let Some(exports) = exports.as_ref() {
            fs::write(
                exports.join(format!("{}.edited.docx", export_name(path))),
                &exported,
            )
            .unwrap_or_else(|error| panic!("write export for {}: {error}", path.display()));
        }
    }
}
