//! Checked-in, original PDF bytes exercise parsing independently of the writer.
//! Native PDFium is required to certify these; absent runtimes are reported.

use super::*;
use crate::test_support::files::{overlay, rotate};
use crate::testing::{representative_edits, representative_hooks};
use std::path::{Path, PathBuf};

pub(super) fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/pdf/generated")
            .join(name),
    )
    .unwrap()
}

pub(super) fn open_fixture(name: &str) -> Option<PdfDocument> {
    match PdfDocument::open(fixture(name)) {
        Ok(document) => Some(document),
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("UNVERIFIED GlassPDF corpus: PDFium unavailable: {error}");
            None
        }
        Err(error) => panic!("fixture {name} failed: {error}"),
    }
}

#[test]
fn committed_corpus_matches_its_manifest() {
    let manifest: serde_json::Value = serde_json::from_slice(&fixture("manifest.json")).unwrap();
    for (name, expected) in manifest.as_object().unwrap() {
        let bytes = fixture(name);
        assert_eq!(bytes.len() as u64, expected["bytes"].as_u64().unwrap());
        assert_eq!(
            PdfRevision::of(&bytes).content_hash,
            expected["sha256"].as_str().unwrap(),
            "regenerate manifest alongside changed fixture {name}"
        );
    }
}

#[test]
fn corpus_links_labels_rotation_annotations_and_anchors_survive_reads() {
    let Some(document) = open_fixture("linked-annotated.pdf") else {
        return;
    };
    let pages = document.pages().unwrap();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0].label, "i");
    assert_eq!(pages[1].label, "7");
    assert_eq!(pages[0].width_points, 300.0);
    assert_eq!(pages[1].intrinsic_rotation_degrees, 90.0);
    let page = document.page_content(1).unwrap();
    assert_eq!(page.links.len(), 2);
    assert!(page
        .links
        .iter()
        .any(|link| matches!(link.target, PdfLinkTarget::InternalPage { page_number: 2 })));
    assert!(page.links.iter().any(|link| matches!(&link.target, PdfLinkTarget::ExternalUrl { uri } if uri == "https://example.com/glasspdf")));
    assert!(page
        .annotations
        .iter()
        .any(
            |annotation| annotation.id.as_deref() == Some("fixture-note")
                && annotation.contents.as_deref() == Some("Retained review note")
        ));
    let hits = document.search("Second page needle", 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_number, 2);
    let resolved = document
        .resolve_anchor(&PdfAnchor::Pdf {
            page_number: 2,
            bbox: None,
            text: Some("Second page needle".into()),
        })
        .unwrap();
    assert_eq!(resolved.bboxes, hits[0].bboxes);
    // Page 2 is turned 90 degrees and its text lies outside the turned
    // page's size taken as a user-space rect, which pdfium-render's
    // bounded `all()` read (see `pdfium::all_text`): plain text, the
    // census and the search excerpt read none of it before 2026-09-30.
    assert!(
        document
            .plain_text()
            .unwrap()
            .ends_with("\nSecond page needle"),
        "{:?}",
        document.plain_text()
    );
    assert_eq!(document.text_census().unwrap().per_page_chars[1], 16);
    assert_eq!(hits[0].excerpt, "Second page needle");
    document.render_page(1, 300).unwrap();
    assert_eq!(document.bytes().unwrap(), fixture("linked-annotated.pdf"));
}

#[test]
fn corpus_image_only_page_has_exact_color_golden_and_no_invented_text() {
    let Some(document) = open_fixture("scan.pdf") else {
        return;
    };
    let raster = image::load_from_memory(&document.render_page(1, 300).unwrap())
        .unwrap()
        .to_rgb8();
    assert_eq!(raster.dimensions(), (300, 400));
    for (x, y, expected) in [
        (75, 100, [255, 0, 0]),
        (225, 100, [0, 255, 0]),
        (75, 300, [0, 0, 255]),
        (225, 300, [255, 255, 0]),
    ] {
        assert_eq!(raster.get_pixel(x, y).0, expected);
    }
    assert!(document.page_content(1).unwrap().text_spans.is_empty());
    assert!(document.search("needle", 5).unwrap().is_empty());
    assert!(document.table_candidates().unwrap().is_empty());
    assert_eq!(document.bytes().unwrap(), fixture("scan.pdf"));
}

#[test]
fn corpus_form_value_and_bounded_long_file_search_are_readable() {
    let Some(form) = open_fixture("filled-form.pdf") else {
        return;
    };
    let fields = form.form_fields().unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "Name");
    assert_eq!(fields[0].value.as_deref(), Some("Fixture Person"));
    assert!(fields[0].fillable);
    let long = open_fixture("long.pdf").unwrap();
    assert_eq!(long.page_count(), 120);
    let hits = long.search("needle", 3).unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(
        hits.iter().map(|hit| hit.page_number).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(long.search("page 120", 5).unwrap()[0].page_number, 120);
    assert!(!long.render_page(120, 160).unwrap().is_empty());
    assert_eq!(long.bytes().unwrap(), fixture("long.pdf"));
}

#[test]
fn corpus_malformed_document_and_invalid_pages_fail_cleanly() {
    let Some(document) = open_fixture("scan.pdf") else {
        return;
    };
    assert!(PdfDocument::open(fixture("malformed.pdf")).is_err());
    for page in [0, 2, usize::MAX] {
        assert!(document.page_content(page).is_err());
        assert!(document.render_page(page, 300).is_err());
    }
}

#[test]
fn signature_values_refuse_rewrites_but_empty_signature_widgets_remain_editable() {
    let Some(signed) = open_fixture("signature-value.pdf") else {
        return;
    };
    let unsigned = open_fixture("unsigned-widget.pdf").unwrap();
    let mixed = open_fixture("mixed-signatures.pdf").unwrap();
    {
        let _guard = crate::operation_guard();
        assert_eq!(signed.inner().signatures().len(), 1);
        assert_eq!(
            signed.inner().signatures().get(0).unwrap().bytes(),
            [1, 2, 3, 4]
        );
        // PDFium counts empty widgets too; count alone is not a signed test.
        assert_eq!(unsigned.inner().signatures().len(), 1);
        assert!(unsigned
            .inner()
            .signatures()
            .get(0)
            .map(|value| value.bytes().is_empty())
            .unwrap_or(true));
    }
    assert!(!signed.capabilities().unwrap().edits);
    assert!(
        !mixed.capabilities().unwrap().edits,
        "an empty first widget must not hide a later signature"
    );
    assert_eq!(
        mixed.rotate(90, None).unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    assert!(!signed.capabilities().unwrap().annotations);
    assert!(signed.capabilities().unwrap().renders_pages);
    assert!(!signed.render_page(1, 160).unwrap().is_empty());
    assert!(signed.plain_text().unwrap().contains("Form fixture"));
    let error = signed.rotate(90, None).unwrap_err();
    assert_eq!(error.kind, PdfErrorKind::SignedRewriteRefused, "{error}");
    assert_eq!(
        signed.split().unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    let overlay: OverlayOp = serde_json::from_value(serde_json::json!({
        "kind": "text", "page": 1, "x": 30, "y": 200, "text": "Refused edit"
    }))
    .unwrap();
    assert_eq!(
        signed.overlay(&[overlay]).unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    let annotation: AnnotationOp = serde_json::from_value(serde_json::json!({
        "kind": "sticky_note", "page": 1, "at": [30, 200], "contents": "Refused comment"
    }))
    .unwrap();
    assert_eq!(
        signed.annotate(&[annotation]).unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    assert_eq!(
        signed
            .fill_form(&std::collections::BTreeMap::from([(
                "Signature".into(),
                FieldValue::Text("Refused value".into())
            )]))
            .unwrap_err()
            .kind,
        PdfErrorKind::SignedRewriteRefused
    );
    assert_eq!(
        PdfDocument::merge(&[&unsigned, &signed]).unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    let transaction = PdfTransaction {
        base_revision: Some(signed.revision().unwrap().clone()),
        actor: None,
        edits: vec![PdfOperation::Rotate {
            degrees: 90,
            pages: None,
        }],
    };
    assert_eq!(
        signed.apply(&transaction).unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    assert_eq!(signed.bytes().unwrap(), fixture("signature-value.pdf"));
    assert!(unsigned.capabilities().unwrap().edits);
    assert!(unsigned.rotate(90, None).is_ok());
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("signed.pdf");
    let output = dir.path().join("rotated.pdf");
    std::fs::write(&source, signed.bytes().unwrap()).unwrap();
    assert_eq!(
        rotate(&source, &output, 90).unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    assert!(
        !output.exists(),
        "refused writes must not publish a partial PDF"
    );
    assert_eq!(
        std::fs::read(&source).unwrap(),
        signed.bytes().unwrap().as_ref()
    );
}

/// Capabilities are computed from the text layer, not asserted: an
/// image-only page offers nothing to select or search, and the reader and
/// agents must hear that from the descriptor rather than from an empty hit
/// list. The path descriptor agrees with the owned handle.
#[test]
fn corpus_capabilities_compute_the_text_layer_instead_of_assuming_it() {
    for (name, has_text) in [
        ("scan.pdf", false),
        ("image-only.pdf", false),
        ("linked-annotated.pdf", true),
        ("long.pdf", true),
    ] {
        let Some(document) = open_fixture(name) else {
            return;
        };
        let capabilities = document.capabilities().unwrap();
        assert_eq!(capabilities.text_selection, has_text, "{name}");
        assert_eq!(capabilities.search, has_text, "{name}");
        assert!(capabilities.renders_pages, "{name}");
        assert_eq!(
            !document.plain_text().unwrap().trim().is_empty(),
            has_text,
            "{name}: the capability must match what extraction yields"
        );
        // The per-page census agrees: a textless document lists every
        // page as without text, and the pages sum to the whole.
        let census = document.text_census().unwrap();
        assert_eq!(census.per_page_chars.len(), document.page_count(), "{name}");
        assert_eq!(
            census.per_page_chars.iter().sum::<usize>(),
            census.chars,
            "{name}"
        );
        if !has_text {
            assert_eq!(
                census.pages_without_text(),
                (1..=document.page_count() as u32).collect::<Vec<_>>(),
                "{name}"
            );
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/pdf/generated")
            .join(name);
        assert_eq!(
            PdfDocument::open_reader(std::fs::File::open(&path).unwrap())
                .unwrap()
                .capabilities()
                .unwrap(),
            capabilities,
            "{name}: a reader-backed handle computes the same capabilities"
        );
    }
}

fn assert_permission_refusal(error: PdfError, needed: &str) {
    assert_eq!(error.kind, PdfErrorKind::EncryptedRewriteRefused, "{error}");
    // Which permission is the disclosure the caller acts on.
    assert!(
        error.message.contains(&format!("the {needed} permission")),
        "{error}"
    );
}

/// Split and merge build a new document with no `/Encrypt`, so an
/// encrypted input is refused whatever its `/P` grants.
fn assert_new_document_refusal(error: PdfError) {
    assert_eq!(error.kind, PdfErrorKind::EncryptedRewriteRefused, "{error}");
    assert!(
        error.message.contains("new, unencrypted document"),
        "{error}"
    );
}

fn stamp() -> OverlayOp {
    serde_json::from_value(serde_json::json!({
        "kind": "text", "page": 1, "x": 30, "y": 200, "text": "Permitted stamp"
    }))
    .unwrap()
}

fn note() -> AnnotationOp {
    serde_json::from_value(serde_json::json!({
        "kind": "sticky_note", "page": 1, "at": [30, 200], "contents": "Permitted comment"
    }))
    .unwrap()
}

fn any_field() -> std::collections::BTreeMap<String, FieldValue> {
    std::collections::BTreeMap::from([("Any".into(), FieldValue::Text("A value".into()))])
}

/// `/P` is read and reported, and a write it denies refuses by name before
/// any scratch copy exists. The owner-only probe (printing denied) stays
/// editable, and each write that saves a scratch copy of it keeps its
/// `/Encrypt` and `/P` (RC4 R2, measured here); split and merge, which build
/// a new unencrypted document, refuse it. The no-changes probe reads and
/// renders but refuses every write GlassPDF offers, through the handle, a
/// transaction and the path adapter alike, and writes nothing.
#[test]
fn corpus_permissions_are_reported_and_denied_writes_refuse() {
    let Some(plain) = open_fixture("linked-annotated.pdf") else {
        return;
    };
    let all = PdfAccessPermissions {
        encrypted: false,
        modify_contents: true,
        annotate: true,
        fill_forms: true,
        assemble: true,
        extract: true,
        print: true,
    };
    assert_eq!(plain.permissions(), Some(all));

    let owner_only = open_fixture("encrypted-owner-only.pdf").unwrap();
    let print_denied = PdfAccessPermissions {
        encrypted: true,
        print: false,
        ..all
    };
    assert_eq!(owner_only.permissions(), Some(print_denied));
    assert!(owner_only.capabilities().unwrap().edits);
    assert!(owner_only
        .plain_text()
        .unwrap()
        .contains("GlassPDF owner-only probe"));
    let (stamped, _) = owner_only.overlay(&[stamp()]).unwrap();
    assert_eq!(stamped.permissions(), Some(print_denied), "overlay output");
    assert!(stamped.plain_text().unwrap().contains("Permitted stamp"));
    let (noted, _) = owner_only.annotate(&[note()]).unwrap();
    assert_eq!(noted.permissions(), Some(print_denied), "annotate output");
    let (rotated, _) = owner_only.rotate(90, None).unwrap();
    assert_eq!(rotated.permissions(), Some(print_denied), "rotate output");
    assert_new_document_refusal(owner_only.split().unwrap_err());
    let error = PdfDocument::merge(&[&plain, &owner_only]).unwrap_err();
    assert_new_document_refusal(error.clone());
    assert!(error.message.contains("input 2 of 2"), "{error}");

    let locked = open_fixture("encrypted-no-changes.pdf").unwrap();
    assert_eq!(
        locked.permissions(),
        Some(PdfAccessPermissions {
            encrypted: true,
            modify_contents: false,
            annotate: false,
            fill_forms: false,
            assemble: false,
            extract: true,
            print: true,
        })
    );
    let capabilities = locked.capabilities().unwrap();
    assert!(!capabilities.edits, "{capabilities:?}");
    assert!(!capabilities.annotations, "{capabilities:?}");
    assert!(capabilities.text_selection, "reads are not restricted");
    assert!(locked
        .plain_text()
        .unwrap()
        .contains("GlassPDF no-changes probe"));
    assert!(!locked.render_page(1, 160).unwrap().is_empty());

    assert_permission_refusal(locked.overlay(&[stamp()]).unwrap_err(), "modify_contents");
    assert_permission_refusal(locked.annotate(&[note()]).unwrap_err(), "annotate");
    // Removing or updating an annotation needs the same /P bit, and is
    // refused before any target is resolved (this one names none).
    let any_note = AnnotationRef::Id {
        id: "any-note".into(),
    };
    assert_permission_refusal(
        locked
            .remove_annotations(std::slice::from_ref(&any_note))
            .unwrap_err(),
        "annotate",
    );
    assert_permission_refusal(
        locked
            .update_annotations(&[AnnotationUpdate {
                target: any_note,
                contents: None,
                author: Some("Refused".into()),
            }])
            .unwrap_err(),
        "annotate",
    );
    assert_permission_refusal(locked.fill_form(&any_field()).unwrap_err(), "fill_forms");
    assert_permission_refusal(locked.flatten(None).unwrap_err(), "modify_contents");
    assert_permission_refusal(locked.rotate(90, None).unwrap_err(), "assemble");
    assert_permission_refusal(locked.split().unwrap_err(), "assemble");
    let error = PdfDocument::merge(&[&plain, &locked]).unwrap_err();
    assert_permission_refusal(error.clone(), "assemble");
    assert!(error.message.contains("input 2 of 2"), "{error}");
    let transaction = PdfTransaction {
        base_revision: Some(locked.revision().unwrap().clone()),
        actor: None,
        edits: vec![PdfOperation::Rotate {
            degrees: 90,
            pages: None,
        }],
    };
    assert_permission_refusal(locked.apply(&transaction).unwrap_err(), "assemble");
    // Every op kind through `apply`, on a handle whose host resolves the
    // stamp's asset: each refuses by the /P bit it needs, so a new op
    // cannot skip the lock. Exhaustive: a new kind names its bit here.
    let hooked =
        PdfDocument::open_with_hooks(fixture("encrypted-no-changes.pdf"), representative_hooks())
            .unwrap();
    for (kind, edit) in representative_edits() {
        let needed = match kind {
            PdfOperationKind::Overlay
            | PdfOperationKind::Crop
            | PdfOperationKind::Flatten
            | PdfOperationKind::Watermark
            | PdfOperationKind::StampImage
            | PdfOperationKind::Redact => "modify_contents",
            PdfOperationKind::FillForm => "fill_forms",
            PdfOperationKind::Annotate
            | PdfOperationKind::RemoveAnnotations
            | PdfOperationKind::UpdateAnnotations => "annotate",
            PdfOperationKind::Rotate
            | PdfOperationKind::DeletePages
            | PdfOperationKind::ReorderPages
            | PdfOperationKind::InsertBlankPages => "assemble",
        };
        let error = hooked
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![edit],
            })
            .expect_err(&format!("{kind:?} wrote into a modify-denied PDF"));
        assert_eq!(
            error.kind,
            PdfErrorKind::EncryptedRewriteRefused,
            "{kind:?}: {error}"
        );
        assert!(
            error.message.contains(&format!("the {needed} permission")),
            "{kind:?}: {error}"
        );
    }
    assert_eq!(locked.bytes().unwrap(), fixture("encrypted-no-changes.pdf"));

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("locked.pdf");
    let output = dir.path().join("stamped.pdf");
    std::fs::write(&source, locked.bytes().unwrap()).unwrap();
    assert_permission_refusal(
        overlay(&source, &output, &[stamp()]).unwrap_err(),
        "modify_contents",
    );
    assert!(!output.exists(), "a refused write publishes nothing");
    let reader = PdfDocument::open_reader(std::fs::File::open(&source).unwrap()).unwrap();
    assert_eq!(reader.permissions(), locked.permissions());
    assert_eq!(reader.capabilities().unwrap(), capabilities);
}

/// R3 reads the bits R2 ignores. Each probe grants exactly one permission
/// bit: bit 9 alone grants form filling (the crate's reading) and bit 6
/// alone grants it too (PDF 32000 Table 22, which the crate misses); bit 11
/// grants assembly without bit 4. `edits` follows what the reader's edit
/// mode can write — annotate or fill — so an assemble-only file reports no
/// edits, and a fill-only file reports edits but not annotations. Writes
/// saved from these RC4-128 sources keep their `/Encrypt` and `/P`.
#[test]
fn corpus_r3_permissions_read_bits_6_9_and_11() {
    let Some(fill_only) = open_fixture("encrypted-r3-fill-only.pdf") else {
        return;
    };
    let none = PdfAccessPermissions {
        encrypted: true,
        modify_contents: false,
        annotate: false,
        fill_forms: false,
        assemble: false,
        extract: false,
        print: false,
    };
    assert_eq!(
        fill_only.permissions(),
        Some(PdfAccessPermissions {
            fill_forms: true,
            ..none
        })
    );
    let capabilities = fill_only.capabilities().unwrap();
    assert!(capabilities.edits, "{capabilities:?}");
    assert!(!capabilities.annotations, "{capabilities:?}");
    // The permission check passes; the probe simply has no fields.
    let error = fill_only.fill_form(&any_field()).unwrap_err();
    assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
    assert!(error.message.contains("no form fields"), "{error}");
    assert_permission_refusal(fill_only.annotate(&[note()]).unwrap_err(), "annotate");
    assert_permission_refusal(
        fill_only.overlay(&[stamp()]).unwrap_err(),
        "modify_contents",
    );
    assert_permission_refusal(fill_only.rotate(90, None).unwrap_err(), "assemble");

    let annotate_only = open_fixture("encrypted-r3-annotate-only.pdf").unwrap();
    let annotate_and_fill = PdfAccessPermissions {
        annotate: true,
        fill_forms: true,
        ..none
    };
    assert_eq!(annotate_only.permissions(), Some(annotate_and_fill));
    let capabilities = annotate_only.capabilities().unwrap();
    assert!(capabilities.edits, "{capabilities:?}");
    assert!(capabilities.annotations, "{capabilities:?}");
    let error = annotate_only.fill_form(&any_field()).unwrap_err();
    assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
    let (noted, _) = annotate_only.annotate(&[note()]).unwrap();
    assert_eq!(
        noted.permissions(),
        Some(annotate_and_fill),
        "annotate output"
    );
    assert_permission_refusal(annotate_only.flatten(None).unwrap_err(), "modify_contents");
    assert_permission_refusal(
        annotate_only.overlay(&[stamp()]).unwrap_err(),
        "modify_contents",
    );
    assert_permission_refusal(annotate_only.rotate(90, None).unwrap_err(), "assemble");

    let assemble_only = open_fixture("encrypted-r3-assemble-only.pdf").unwrap();
    let assemble = PdfAccessPermissions {
        assemble: true,
        ..none
    };
    assert_eq!(assemble_only.permissions(), Some(assemble));
    let capabilities = assemble_only.capabilities().unwrap();
    assert!(!capabilities.edits, "{capabilities:?}");
    assert!(!capabilities.annotations, "{capabilities:?}");
    let (rotated, _) = assemble_only.rotate(90, None).unwrap();
    assert_eq!(rotated.permissions(), Some(assemble), "rotate output");
    assert_new_document_refusal(assemble_only.split().unwrap_err());
    assert_permission_refusal(
        assemble_only.overlay(&[stamp()]).unwrap_err(),
        "modify_contents",
    );
    assert_permission_refusal(assemble_only.annotate(&[note()]).unwrap_err(), "annotate");
    assert_permission_refusal(
        assemble_only.fill_form(&any_field()).unwrap_err(),
        "fill_forms",
    );
}

/// The case the permission-bit policy exists for: an owner-password form
/// that grants filling alone, opened with no password. `fill_form` writes
/// the field; the output keeps `/Encrypt` and the source's `/P`, holds
/// neither value in plaintext, and reads the new value back after a reopen.
#[test]
fn corpus_encrypted_form_fills_and_stays_encrypted() {
    let Some(form) = open_fixture("encrypted-r3-form.pdf") else {
        return;
    };
    let fill_only = Some(PdfAccessPermissions {
        encrypted: true,
        modify_contents: false,
        annotate: false,
        fill_forms: true,
        assemble: false,
        extract: false,
        print: false,
    });
    assert_eq!(form.permissions(), fill_only);
    let fields = form.form_fields().unwrap();
    assert_eq!(fields.len(), 1, "{fields:?}");
    assert_eq!(fields[0].value.as_deref(), Some("Encrypted Person"));
    let value = "Filled Behind RC4";
    let values =
        std::collections::BTreeMap::from([("Name".into(), FieldValue::Text(value.into()))]);
    let (filled, report) = form.fill_form(&values).unwrap();
    assert_eq!(report.filled.len(), 1, "{report:?}");
    assert_eq!(report.filled[0].read_back.as_deref(), Some(value));
    assert_eq!(report.filled[0].visible_in_render, Some(true), "{report:?}");

    let output = filled.bytes().unwrap().into_owned();
    assert!(
        contains_bytes(&output, b"/Encrypt"),
        "the output kept /Encrypt"
    );
    for plaintext in [value, "Encrypted Person", "GlassPDF R3 form probe"] {
        assert!(
            !contains_bytes(&output, plaintext.as_bytes()),
            "{plaintext:?} in plaintext"
        );
    }
    let reopened = PdfDocument::open(output).unwrap();
    assert_eq!(reopened.permissions(), fill_only, "the output kept /P");
    assert_eq!(
        reopened.form_fields().unwrap()[0].value.as_deref(),
        Some(value)
    );
    // Every other write still refuses, on the output as on the source.
    assert_permission_refusal(reopened.annotate(&[note()]).unwrap_err(), "annotate");
    assert_permission_refusal(reopened.overlay(&[stamp()]).unwrap_err(), "modify_contents");
    assert_permission_refusal(reopened.rotate(90, None).unwrap_err(), "assemble");
}

fn raster_of(document: &PdfDocument, page: usize, width: u32) -> image::RgbImage {
    image::load_from_memory(&document.render_page(page, width).unwrap())
        .unwrap()
        .to_rgb8()
}

fn ink(raster: &image::RgbImage) -> usize {
    raster
        .pixels()
        .filter(|pixel| pixel.0 != [255, 255, 255])
        .count()
}

/// A Base14 font with no ToUnicode CMap still extracts, through its
/// declared WinAnsiEncoding, as the exact string the generator wrote. The
/// font is reported as not embedded, which is what it is.
#[test]
fn corpus_font_without_tounicode_extracts_through_winansi() {
    let Some(document) = open_fixture("font-no-tounicode.pdf") else {
        return;
    };
    assert_eq!(document.plain_text().unwrap(), "No ToUnicode probe");
    assert_eq!(document.text_census().unwrap().chars, 16);
    let content = document.page_content(1).unwrap();
    assert_eq!(content.text_spans.len(), 1);
    assert_eq!(content.text_spans[0].text, "No ToUnicode probe");
    let hits = document.search("ToUnicode", 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_number, 1);
    assert_eq!(
        document.fonts(usize::MAX).unwrap().fonts,
        vec![PdfFontUsage {
            name: "Helvetica".into(),
            embedded: false
        }]
    );
    assert!(ink(&raster_of(&document, 1, 300)) > 0);
    assert_eq!(document.bytes().unwrap(), fixture("font-no-tounicode.pdf"));
}

/// A Type3 font's glyphs are content streams, not outlines. The probe's
/// two glyphs (a stroked triangle, a filled rectangle) render as ink, and
/// their names map through the `Differences` encoding to the text the
/// generator drew, `ABAB`, measured here. Each 500-unit glyph at 48 pt is
/// 24 pt wide, so the span is 96 pt from x = 30.
#[test]
fn corpus_type3_font_parses_and_renders() {
    let Some(document) = open_fixture("font-type3.pdf") else {
        return;
    };
    assert_eq!(document.plain_text().unwrap(), "ABAB");
    let spans = document.page_content(1).unwrap().text_spans;
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "ABAB");
    let [x0, y0, x1, y1] = spans[0].bbox;
    assert_eq!((x0, x1), (30.0, 126.0), "{:?}", spans[0].bbox);
    assert!(y1 - y0 > 24.0, "{:?}", spans[0].bbox);
    assert_eq!(
        document.fonts(usize::MAX).unwrap().fonts,
        vec![PdfFontUsage {
            name: "(unnamed)".into(),
            embedded: true
        }]
    );
    // The first glyph is the stroked triangle; the second, a filled
    // rectangle at x 54-78 pt, y 300-333.6 pt, is solid black at its center.
    let raster = raster_of(&document, 1, 300);
    assert_eq!(raster.get_pixel(66, 400 - 316).0, [0, 0, 0]);
    assert!(ink(&raster) > 1000, "{}", ink(&raster));
    assert_eq!(document.bytes().unwrap(), fixture("font-type3.pdf"));
}

/// The no-text-layer path in miniature: one 2x2 image as the whole page.
/// Nothing extracts, nothing matches, no table is invented, and the page
/// still renders its image (red, green / blue, white).
#[test]
fn corpus_image_only_has_no_text_layer() {
    let Some(document) = open_fixture("image-only.pdf") else {
        return;
    };
    let census = document.text_census().unwrap();
    assert_eq!((census.pages, census.chars), (1, 0));
    assert!(document.page_content(1).unwrap().text_spans.is_empty());
    assert!(document.search("a", 5).unwrap().is_empty());
    assert!(document.table_candidates().unwrap().is_empty());
    assert!(document.fonts(usize::MAX).unwrap().fonts.is_empty());
    // The manifest's "the image XObject is enumerable": one 2x2 image.
    let images = document.images(1).unwrap();
    assert_eq!(images.len(), 1, "{images:?}");
    assert_eq!((images[0].width_px, images[0].height_px), (2, 2));
    let raster = raster_of(&document, 1, 300);
    assert_eq!(raster.dimensions(), (300, 300));
    for (x, y, expected) in [
        (75, 75, [255, 0, 0]),
        (225, 75, [0, 255, 0]),
        (75, 225, [0, 0, 255]),
        (225, 225, [255, 255, 255]),
    ] {
        assert_eq!(raster.get_pixel(x, y).0, expected, "({x}, {y})");
    }
    assert_eq!(document.bytes().unwrap(), fixture("image-only.pdf"));
}

/// Every in-use xref offset is zero, so the table is useless. PDFium
/// rebuilds it by scanning and recovers the document whole (measured
/// 2026-09-28); the test pins that outcome by reading the recovered file
/// exactly as it reads the intact one it was cut from.
#[test]
fn corpus_bad_xref_recovers_or_fails_cleanly() {
    let Some(intact) = open_fixture("linked-annotated.pdf") else {
        return;
    };
    let recovered = PdfDocument::open(fixture("malformed-bad-xref.pdf"))
        .expect("PDFium recovers a zeroed xref by scanning; a refusal here is a change");
    eprintln!("bad xref: recovered {} pages", recovered.page_count());
    assert_eq!(recovered.pages().unwrap(), intact.pages().unwrap());
    for page in 1..=2 {
        assert_eq!(
            recovered.page_content(page).unwrap(),
            intact.page_content(page).unwrap(),
            "page {page}"
        );
        assert_eq!(
            raster_of(&recovered, page, 300),
            raster_of(&intact, page, 300),
            "page {page}"
        );
    }
    assert_eq!(
        recovered.plain_text().unwrap(),
        intact.plain_text().unwrap()
    );
    let hits = recovered.search("Second page needle", 5).unwrap();
    assert_eq!(hits, intact.search("Second page needle", 5).unwrap());
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_number, 2);
    assert_eq!(
        recovered.bytes().unwrap(),
        fixture("malformed-bad-xref.pdf")
    );
}

pub(super) const TRUNCATED_REFUSED: &str = "TRUNCATED REFUSED:";

/// The 120-page file cut mid-object with no `%%EOF` must never hang,
/// abort or panic. It runs in a child process that is killed if it has
/// not ended within 20 s, so a native hang fails this test instead of the
/// suite.
/// PDFium refuses it with a format error (measured 2026-09-28) rather
/// than recovering partial pages; the child pins that.
#[test]
fn corpus_truncated_file_never_hangs() {
    if test_support::is_child() {
        test_support::stall_if_asked();
        return open_truncated_in_this_process();
    }
    let run = test_support::run_child(
        "corpus::corpus_truncated_file_never_hangs",
        &[],
        std::time::Duration::from_secs(20),
        None,
    );
    match run.outcome {
        test_support::ChildOutcome::Exited(0) => assert!(
            run.output.contains(TRUNCATED_REFUSED),
            "the child exited green without reporting an outcome"
        ),
        test_support::ChildOutcome::Exited(test_support::UNVERIFIED_EXIT) => {
            eprintln!("UNVERIFIED GlassPDF corpus: the truncated-file child had no PDFium");
        }
        outcome => panic!(
            "the truncated file ended {outcome:?} after {:?}; the child's output is above",
            run.elapsed
        ),
    }
}

fn open_truncated_in_this_process() {
    let bytes = fixture("malformed-truncated.pdf");
    match PdfDocument::open(bytes) {
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("UNVERIFIED GlassPDF corpus: PDFium unavailable: {error}");
            std::process::exit(test_support::UNVERIFIED_EXIT);
        }
        Err(error) => {
            assert_eq!(error.kind, PdfErrorKind::Malformed, "{error}");
            eprintln!("{TRUNCATED_REFUSED} {}", error.message.replace('\n', " "));
        }
        Ok(document) => panic!(
            "PDFium now recovers {} pages of the truncated file; pin the new outcome",
            document.page_count()
        ),
    }
}

/// `encrypted-user.pdf`'s fixture passwords (README.md): constants that
/// protect nothing, and the strings the leak scan looks for.
const USER_PASSWORD: &str = "glasspdf";
const OWNER_PASSWORD: &str = "glass-owner-probe";
const WRONG_PASSWORD: &str = "Wr0ng-glass-guess";
const USER_PROBE: &str = "GlassPDF encrypted user probe";

fn password(value: &str) -> PdfPassword {
    PdfPassword::new(value.to_string()).unwrap()
}

fn system_hooks() -> std::sync::Arc<dyn PdfHooks> {
    std::sync::Arc::new(SystemHooks)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The user-password probe opens only with the host's password. Without
/// one PDFium refuses it (`PasswordRequired`) — a refusal of this file, not
/// an unavailable library; with a wrong one, `PasswordIncorrect`; with the
/// user or the owner password it reads, from bytes and from a reader alike.
/// Its `/P` (-4, R2) grants every write, and PDFium's save keeps its
/// `/Encrypt` (`encrypted_save_behavior_is_measured`), so writes run: each
/// output is encrypted under the same password, needs it to reopen, and
/// carries it for the next write. Split and merge, which build a new
/// unencrypted document, still refuse. No error, value, report or receipt
/// prints any of the passwords.
#[test]
fn corpus_encrypted_user_password_opens_only_with_the_host_password() {
    let Some(_) = open_fixture("scan.pdf") else {
        return;
    };
    let bytes = fixture("encrypted-user.pdf");
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/pdf/generated")
        .join("encrypted-user.pdf");
    let reader = || std::fs::File::open(&path).unwrap();
    assert!(!contains_bytes(&bytes, USER_PROBE.as_bytes()));
    assert!(contains_bytes(&bytes, b"/Encrypt"));

    let required = PdfDocument::open(bytes.clone()).unwrap_err();
    assert_eq!(required.kind, PdfErrorKind::PasswordRequired, "{required}");
    let required_reader = PdfDocument::open_reader(reader()).unwrap_err();
    assert_eq!(required_reader.kind, PdfErrorKind::PasswordRequired);
    let incorrect =
        PdfDocument::open_with_password(bytes.clone(), password(WRONG_PASSWORD), system_hooks())
            .unwrap_err();
    assert_eq!(
        incorrect.kind,
        PdfErrorKind::PasswordIncorrect,
        "{incorrect}"
    );
    let incorrect_reader =
        PdfDocument::open_reader_with_password(reader(), password(WRONG_PASSWORD)).unwrap_err();
    assert_eq!(incorrect_reader.kind, PdfErrorKind::PasswordIncorrect);

    let document =
        PdfDocument::open_with_password(bytes.clone(), password(USER_PASSWORD), system_hooks())
            .unwrap();
    assert!(document.plain_text().unwrap().contains(USER_PROBE));
    let all_granted = PdfAccessPermissions {
        encrypted: true,
        modify_contents: true,
        annotate: true,
        fill_forms: true,
        assemble: true,
        extract: true,
        print: true,
    };
    assert_eq!(document.permissions(), Some(all_granted));
    let capabilities = document.capabilities().unwrap();
    assert!(
        capabilities.edits && capabilities.annotations,
        "{capabilities:?}"
    );
    let owner =
        PdfDocument::open_with_password(bytes.clone(), password(OWNER_PASSWORD), system_hooks())
            .unwrap();
    assert!(owner.plain_text().unwrap().contains(USER_PROBE));
    let lazy = PdfDocument::open_reader_with_password(reader(), password(USER_PASSWORD)).unwrap();
    assert!(lazy.plain_text().unwrap().contains(USER_PROBE));
    assert_eq!(lazy.revision().unwrap(), document.revision().unwrap());

    let (noted, report) = document.annotate(&[note()]).unwrap();
    let output = noted.bytes().unwrap().into_owned();
    assert!(
        contains_bytes(&output, b"/Encrypt"),
        "the output kept /Encrypt"
    );
    assert!(
        !contains_bytes(&output, b"Permitted comment"),
        "the note is encrypted"
    );
    assert!(!contains_bytes(&output, USER_PROBE.as_bytes()));
    let error = PdfDocument::open(output.clone()).unwrap_err();
    assert_eq!(error.kind, PdfErrorKind::PasswordRequired, "{error}");
    let reopened =
        PdfDocument::open_with_password(output, password(USER_PASSWORD), system_hooks()).unwrap();
    assert!(reopened
        .annotations()
        .unwrap()
        .iter()
        .any(|annotation| annotation.contents.as_deref() == Some("Permitted comment")));
    // The output carries the password: the next write reparses it.
    let (stamped, _) = noted.overlay(&[stamp()]).unwrap();
    assert!(stamped.plain_text().unwrap().contains("Permitted stamp"));
    let (rotated, _) = lazy.rotate(90, None).unwrap();
    assert_eq!(rotated.pages().unwrap()[0].intrinsic_rotation_degrees, 90.0);
    let transaction = PdfTransaction {
        base_revision: Some(document.revision().unwrap().clone()),
        actor: None,
        edits: vec![PdfOperation::Annotate {
            annotations: vec![note()],
        }],
    };
    let (_, receipt) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_new_document_refusal(document.split().unwrap_err());
    assert_new_document_refusal(PdfDocument::merge(&[&document]).unwrap_err());

    // PdfPassword's refusal of a NUL, and its own Debug and Display.
    let nul = PdfPassword::new(format!("{USER_PASSWORD}\0{WRONG_PASSWORD}")).unwrap_err();
    assert_eq!(nul.kind, PdfErrorKind::InvalidRequest, "{nul}");
    let printed = [
        format!("{required:?} {required}"),
        format!("{required_reader:?} {required_reader}"),
        format!("{incorrect:?} {incorrect}"),
        format!("{incorrect_reader:?} {incorrect_reader}"),
        format!("{nul:?} {nul}"),
        format!("{:?} {}", password(USER_PASSWORD), password(OWNER_PASSWORD)),
        format!("{document:?} {owner:?} {lazy:?} {noted:?} {stamped:?}"),
        format!("{report:?} {receipt:?}"),
        serde_json::to_string(&receipt).unwrap(),
        serde_json::to_string(&report).unwrap(),
    ];
    for text in printed {
        for secret in [USER_PASSWORD, OWNER_PASSWORD, WRONG_PASSWORD] {
            assert!(!text.contains(secret), "{secret:?} leaked into: {text}");
        }
    }
}

/// What PDFium's save does to an encrypted source, measured on the RC4
/// probes (R2 and R3) below the GlassPDF write path: the bytes of a scratch
/// copy unlocked with a password, a sticky note added, saved. Every save
/// keeps `/Encrypt`, encrypts the new note's string, and leaves the source
/// text encrypted. A user-password output still needs that password. The
/// owner password grants every permission to its own handle, and the
/// output keeps the source's `/P` for every reader without it. This is the
/// finding GlassPDF's write policy rests on: a write `/P` grants keeps the
/// encryption, so it is allowed (split and merge, which build a new
/// document, are not). A PDFium that stopped keeping `/Encrypt` fails this.
#[test]
fn encrypted_save_behavior_is_measured() {
    let Some(_) = open_fixture("scan.pdf") else {
        return;
    };
    let _guard = crate::operation_guard();
    let every = PdfAccessPermissions {
        encrypted: true,
        modify_contents: true,
        annotate: true,
        fill_forms: true,
        assemble: true,
        extract: true,
        print: true,
    };
    let none = PdfAccessPermissions {
        encrypted: true,
        modify_contents: false,
        annotate: false,
        fill_forms: false,
        assemble: false,
        extract: false,
        print: false,
    };
    let print_denied = PdfAccessPermissions {
        print: false,
        ..every
    };
    // (fixture, password, the handle's permissions, the output's permissions
    // for a reader with no password; None: the output needs the password)
    let cases = [
        ("encrypted-user.pdf", USER_PASSWORD, every, None),
        ("encrypted-user.pdf", OWNER_PASSWORD, every, None),
        (
            "encrypted-owner-only.pdf",
            "",
            print_denied,
            Some(print_denied),
        ),
        (
            "encrypted-owner-only.pdf",
            "ownerpass",
            every,
            Some(print_denied),
        ),
        (
            "encrypted-no-changes.pdf",
            "ownerpass",
            every,
            Some(PdfAccessPermissions {
                extract: true,
                print: true,
                ..none
            }),
        ),
        (
            "encrypted-r3-fill-only.pdf",
            "ownerpass",
            every,
            Some(PdfAccessPermissions {
                fill_forms: true,
                ..none
            }),
        ),
    ];
    for (name, secret, unlocked, kept) in cases {
        let source = fixture(name);
        let mut scratch = crate::backend::open_bytes(source, Some(&password(secret))).unwrap();
        assert_eq!(
            pdfium::access_permissions(&scratch),
            Some(unlocked),
            "{name}"
        );
        scratch
            .pages_mut()
            .get(0)
            .unwrap()
            .annotations_mut()
            .create_text_annotation("Measured note")
            .unwrap();
        let saved = scratch.save_to_bytes().unwrap();
        assert!(
            contains_bytes(&saved, b"/Encrypt"),
            "{name}: /Encrypt dropped"
        );
        assert!(
            !contains_bytes(&saved, b"Measured note"),
            "{name}: note in plaintext"
        );
        assert!(
            !contains_bytes(&saved, b"probe"),
            "{name}: text in plaintext"
        );
        let reopened = crate::backend::open_bytes(saved.clone(), None);
        match kept {
            None => {
                let kind = reopened.map(drop).unwrap_err().kind;
                assert_eq!(kind, PdfErrorKind::PasswordRequired, "{name}");
                crate::backend::open_bytes(saved, Some(&password(secret))).unwrap();
            }
            Some(kept) => {
                let reopened = reopened.unwrap();
                assert_eq!(pdfium::access_permissions(&reopened), Some(kept), "{name}");
            }
        }
        eprintln!(
            "MEASURED encrypted save {name} (password {}): /Encrypt kept, new string \
             encrypted, output {}",
            if secret.is_empty() { "empty" } else { "given" },
            match kept {
                None => "needs the same password".to_string(),
                Some(kept) => format!("opens without one with {kept:?}"),
            }
        );
    }
}

/// The outline lists the probe's four entries depth first, with the page
/// each one's `/Dest` or GoTo action targets, and none for the entry with
/// no destination; its UTF-16BE title decodes. `/Info` reads whole.
#[test]
fn corpus_outline_and_metadata_read_back() {
    let Some(document) = open_fixture("outline-metadata.pdf") else {
        return;
    };
    let entry = |title: &str, depth, page_number| PdfOutlineItem {
        title: title.to_string(),
        depth,
        page_number,
    };
    assert_eq!(
        document.outline(100),
        PdfOutline {
            items: vec![
                entry("Chapter 1", 0, Some(1)),
                entry("Section 1.1", 1, Some(2)),
                entry("Chapter 2", 0, Some(3)),
                entry("R\u{e9}sum\u{e9}", 0, None),
            ],
            truncated: false,
        }
    );
    let capped = document.outline(1);
    assert_eq!(capped.items, vec![entry("Chapter 1", 0, Some(1))]);
    assert!(capped.truncated);
    assert_eq!(
        document.metadata(),
        PdfMetadataInfo {
            title: Some("GlassPDF outline probe".into()),
            author: Some("GlassWork fixtures".into()),
            subject: Some("Outline and metadata reads".into()),
            keywords: Some("outline, metadata".into()),
            creator: Some("generate.py".into()),
            producer: Some("GlassPDF fixture generator".into()),
            creation_date: Some("D:20260928120000Z".into()),
            modification_date: Some("D:20260929080000Z".into()),
        }
    );
}

// ---------------------------------------------------------------------------
// Render goldens
// ---------------------------------------------------------------------------

/// The highlight's rectangle on the annotated scan, in PDF points. It sits
/// on the blue quadrant: a multiply-blended yellow is invisible over red,
/// green and yellow, and turns blue black.
const GOLDEN_HIGHLIGHT: [f32; 4] = [30.0, 40.0, 120.0, 70.0];
const ANNOTATED_SCAN: &str = "scan.pdf + annotate(sticky_note, highlight, square)";

/// `scan.pdf` with a sticky note on its red quadrant, a highlight on its
/// blue one and a square on its yellow one. Ids and dates differ per run;
/// pixels do not.
fn annotated_scan(scan: &PdfDocument, with_highlight: bool) -> PdfDocument {
    let mut ops = vec![serde_json::json!({
        "kind": "sticky_note", "page": 1, "at": [40, 330], "contents": "Golden note"
    })];
    if with_highlight {
        ops.push(serde_json::json!({
            "kind": "highlight", "page": 1, "rects": [GOLDEN_HIGHLIGHT]
        }));
    }
    ops.push(serde_json::json!({
        "kind": "square", "page": 1, "rect": [180, 40, 270, 150]
    }));
    let ops: Vec<AnnotationOp> = serde_json::from_value(serde_json::Value::Array(ops)).unwrap();
    scan.annotate(&ops).unwrap().0
}

/// Tolerant regression goldens for text, rotation, overlapping text and
/// annotation appearances: 16 x 16 per-channel block means, each allowed to
/// drift by the golden's tolerance. `GLASSPDF_UPDATE_GOLDENS=1` rewrites
/// them from this run and prints what moved.
///
/// The annotated scan also proves the goldens can see what they guard: the
/// same input without its highlight drifts past tolerance, and only in the
/// blocks the highlight covers.
#[test]
fn corpus_render_goldens_hold() {
    let Some(long) = open_fixture("long.pdf") else {
        return;
    };
    test_support::check_golden("long-p1", "long.pdf", 1, &raster_of(&long, 1, 600));

    let linked = open_fixture("linked-annotated.pdf").unwrap();
    let rotated = raster_of(&linked, 2, 400);
    assert_eq!(
        rotated.dimensions(),
        (400, 300),
        "a /Rotate 90 portrait page renders landscape"
    );
    test_support::check_golden("linked-p2-rotated", "linked-annotated.pdf", 2, &rotated);

    let overlapping = open_fixture("overlapping-text.pdf").unwrap();
    test_support::check_golden(
        "overlapping-p1",
        "overlapping-text.pdf",
        1,
        &raster_of(&overlapping, 1, 600),
    );

    let scan = open_fixture("scan.pdf").unwrap();
    let annotated = raster_of(&annotated_scan(&scan, true), 1, 300);
    test_support::check_golden("annotated-scan-p1", ANNOTATED_SCAN, 1, &annotated);

    let golden = test_support::load_golden("annotated-scan-p1");
    let unhighlighted = raster_of(&annotated_scan(&scan, false), 1, 300);
    let drifted = test_support::drift(&golden, &unhighlighted);
    assert!(
        !drifted.is_empty(),
        "dropping the highlight must fail the annotated golden"
    );
    // 300 px for a 300 x 400 pt page: one pixel per point, y flipped.
    let [x0, y0, x1, y1] = GOLDEN_HIGHLIGHT.map(|value| value as u32);
    let covered = test_support::blocks_touching((300, 400), [x0, 400 - y1, x1, 400 - y0]);
    for block in &drifted {
        assert!(
            covered.contains(&(block.row, block.column)),
            "{block} lies outside the highlight"
        );
    }
    eprintln!(
        "golden mutation: without the highlight {} of its {} blocks drift: {}",
        drifted.len(),
        covered.len(),
        drifted
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
}

// ---------------------------------------------------------------------------
// Donated real-world files
// ---------------------------------------------------------------------------

fn donated_pdfs_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        })
        .collect()
}

/// Real-world files dropped into `fixtures/pdf/` or `fixtures/pdf/private/`
/// (both git-ignored, so CI never has any) go through every read the
/// reader and agents use. A file PDFium refuses to open is a clean outcome
/// and is reported; once a file opens, every read must succeed. Each file
/// prints one measurement line, and its bytes on disk must not change.
///
/// With no donated files it prints `DONATED CORPUS ABSENT` and passes: the
/// committed probes cover CI. The wording avoids the words CI's PDF gates
/// fail on, because an absent donation is not a skipped assertion there.
#[test]
fn corpus_donated_files_read_without_panicking() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf");
    let mut donated = donated_pdfs_in(&root);
    donated.extend(donated_pdfs_in(&root.join("private")));
    donated.sort();
    if donated.is_empty() {
        eprintln!(
            "DONATED CORPUS ABSENT: no *.pdf in fixtures/pdf/ or fixtures/pdf/private/; \
             the committed probes in generated/ cover this run"
        );
        return;
    }
    // Binds PDFium and opens a form with a text font before the first timed
    // open, so open_ms never includes PDFium's one-time library and font
    // setup (~0.7 s on the first form file, measured 2026-09-28).
    let Some(_) = open_fixture("filled-form.pdf") else {
        return;
    };
    for path in donated {
        let name = path.strip_prefix(&root).unwrap().display().to_string();
        let source = std::fs::read(&path).unwrap();
        let started = std::time::Instant::now();
        let document = match PdfDocument::open(source.clone()) {
            Ok(document) => document,
            Err(error) => {
                eprintln!(
                    "DONATED {name}: refused to open ({:?}): {}",
                    error.kind,
                    error.message.replace('\n', " ")
                );
                assert_eq!(std::fs::read(&path).unwrap(), source, "{name}");
                continue;
            }
        };
        let open_ms = started.elapsed().as_millis();
        let pages = document.pages().expect(&name);
        document.render_page(1, 800).expect(&name);
        let content = document.page_content(1).expect(&name);
        let hits = document.search("the", 50).expect(&name);
        let fields = document.form_fields().expect(&name);
        let annotations = document.annotations().expect(&name);
        let census = document.text_census().expect(&name);
        let tables = document.table_candidates().expect(&name);
        eprintln!(
            "DONATED {name}: pages={} chars={} fields={} annotations={} page1_spans={} \
             the_hits={} tables={} open_ms={open_ms}",
            pages.len(),
            census.chars,
            fields.len(),
            annotations.len(),
            content.text_spans.len(),
            hits.len(),
            tables.len(),
        );
        assert_eq!(document.bytes().unwrap(), source.as_slice(), "{name}");
        drop(document);
        assert_eq!(std::fs::read(&path).unwrap(), source, "{name}");
    }
}

/// The IRS W-9 (Rev. March 2024 as fetched 2026-09-28), committed byte for
/// byte under `fixtures/pdf/real/`: a hybrid AcroForm + XFA form with a
/// usage-rights signature, AppendOnly and comb fields — traits no generated
/// probe carries.
const FW9_SHA256: &str = "2d420cbb4123dcf1fb82595b2359cfbb5d81f00b9df9d359fcc7af361d093f53";

pub(super) fn open_fw9() -> Option<(Vec<u8>, PdfDocument)> {
    let bytes =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/real/fw9.pdf"))
            .unwrap();
    assert_eq!(PdfRevision::of(&bytes).content_hash, FW9_SHA256);
    match PdfDocument::open(bytes.clone()) {
        Ok(document) => Some((bytes, document)),
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("UNVERIFIED GlassPDF W-9: PDFium unavailable: {error}");
            None
        }
        Err(error) => panic!("fw9.pdf failed: {error}"),
    }
}

const W9_PAGE1: &str = "topmostSubform[0].Page1[0].";

fn w9(name: &str) -> String {
    format!("{W9_PAGE1}{name}")
}

/// Independent-reader regression. Explicitly invoked where Poppler is
/// installed; its fallback font is part of this SDK, so a missing system
/// font cannot masquerade as a failed form write.
#[test]
#[ignore = "requires Poppler: set GLASSPDF_POPPLER_BIN or install pdftoppm"]
fn real_w9_fill_is_visible_in_poppler_with_a_known_font_fallback() {
    let (bytes, document) = open_fw9().expect("this interop check requires PDFium");
    let name = w9("f1_01[0]");
    let field = document
        .form_fields()
        .unwrap()
        .into_iter()
        .find(|field| field.name == name)
        .unwrap();
    let (filled, report) = document
        .fill_form(&std::collections::BTreeMap::from([(
            name,
            FieldValue::Text("GlassWork Audit Company".into()),
        )]))
        .unwrap();
    assert!(report.filled[0].set_as_requested);
    let dir = tempfile::tempdir().unwrap();
    let fonts = dir.path().join("fonts");
    std::fs::create_dir(&fonts).unwrap();
    std::fs::write(
        fonts.join("Inter-Regular.ttf"),
        include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    )
    .unwrap();
    let xml_path = |path: &Path| {
        path.to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
    };
    let config = dir.path().join("fonts.conf");
    std::fs::write(
        &config,
        format!(
            "<fontconfig><dir>{}</dir><cachedir>{}</cachedir>\
             <match target=\"pattern\"><edit name=\"family\" mode=\"assign\" binding=\"strong\">\
             <string>Inter</string></edit></match></fontconfig>",
            xml_path(&fonts),
            xml_path(&dir.path().join("font-cache")),
        ),
    )
    .unwrap();
    let renderer = std::env::var_os("GLASSPDF_POPPLER_BIN").unwrap_or_else(|| "pdftoppm".into());
    let render = |name: &str, bytes: &[u8]| {
        let pdf = dir.path().join(format!("{name}.pdf"));
        let prefix = dir.path().join(name);
        std::fs::write(&pdf, bytes).unwrap();
        let result = std::process::Command::new(&renderer)
            .env("FONTCONFIG_FILE", &config)
            .args([
                "-f",
                "1",
                "-singlefile",
                "-scale-to-x",
                "1200",
                "-scale-to-y",
                "-1",
                "-png",
            ])
            .arg(pdf)
            .arg(&prefix)
            .output()
            .expect("run Poppler with the configured fallback font");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        image::load_from_memory(&std::fs::read(prefix.with_extension("png")).unwrap())
            .unwrap()
            .to_rgb8()
    };
    let before = render("source", &bytes);
    let after = render("filled", &filled.bytes().unwrap());
    assert_eq!(before.dimensions(), after.dimensions());
    let page = &document.pages().unwrap()[0];
    let scale = before.width() as f32 / page.width_points;
    let [left, bottom, right, top] = field.rect;
    let mut added = 0;
    for y in ((page.height_points - top) * scale).ceil() as u32
        ..((page.height_points - bottom) * scale).floor() as u32
    {
        for x in (left * scale).ceil() as u32..(right * scale).floor() as u32 {
            if before
                .get_pixel(x, y)
                .0
                .iter()
                .zip(after.get_pixel(x, y).0)
                .any(|(was, now)| was.saturating_sub(now) > 48)
            {
                added += 1;
            }
        }
    }
    assert!(
        added > 100,
        "Poppler shows no filled value: only {added} new ink pixels"
    );
    assert_eq!(document.bytes().unwrap(), bytes);
}

#[test]
fn real_w9_fields_and_form_traits_are_read() {
    let Some((bytes, document)) = open_fw9() else {
        return;
    };
    assert_eq!(document.page_count(), 6);
    let fields = document.form_fields().unwrap();
    assert_eq!(fields.len(), 23, "{fields:?}");
    let by_name = |name: &str| {
        fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("no {name} in {fields:?}"))
    };
    let name = by_name(&w9("f1_01[0]"));
    assert_eq!(
        (name.kind, name.page, name.max_length),
        (FormFieldKind::Text, 1, None)
    );
    let individual = by_name(&w9("Boxes3a-b_ReadOrder[0].c1_1[0]"));
    assert_eq!(individual.kind, FormFieldKind::Checkbox);
    assert_eq!(individual.value.as_deref(), Some("false"));
    // The SSN is three comb fields limited to 3, 2 and 4 characters.
    for (field, max) in [("f1_11[0]", 3), ("f1_12[0]", 2), ("f1_13[0]", 4)] {
        assert_eq!(by_name(&w9(field)).max_length, Some(max), "{field}");
    }
    assert_eq!(
        fields
            .iter()
            .filter(|f| f.kind == FormFieldKind::Checkbox)
            .count(),
        8
    );
    assert!(fields.iter().all(|field| field.page == 1 && field.fillable));
    assert_eq!(
        document.form_traits(),
        PdfFormTraits {
            xfa: PdfXfa::Hybrid,
            usage_rights_signature: Some(true),
            sig_flags_append_only: Some(true),
        }
    );
    assert_eq!(document.bytes().unwrap(), bytes.as_slice());
}

/// Probe 26 on the vendored PDFium: each W-9 tax-classification box reads
/// its own caption, and the text fields read the caption above them. The
/// W-9 declares no `/TU` tooltip, so this is the only label a reader gets.
#[test]
fn real_w9_fields_carry_the_printed_label_beside_them() {
    let Some((_, document)) = open_fw9() else {
        return;
    };
    let fields = document.form_fields().unwrap();
    for field in &fields {
        eprintln!("W-9 LABEL {} -> {:?}", field.name, field.nearby_text);
    }
    let label = |name: &str| {
        fields
            .iter()
            .find(|field| field.name == w9(name))
            .unwrap_or_else(|| panic!("no {name}"))
            .nearby_text
            .clone()
    };
    let options = [
        "Individual/sole proprietor",
        "C corporation",
        "S corporation",
        "Partnership",
        "Trust/estate",
    ];
    for (index, option) in options.iter().enumerate() {
        assert_eq!(
            label(&format!("Boxes3a-b_ReadOrder[0].c1_1[{index}]")).as_deref(),
            Some(*option),
            "c1_1[{index}]"
        );
    }
    let llc = label("Boxes3a-b_ReadOrder[0].c1_1[5]").unwrap_or_default();
    assert!(
        llc.starts_with("LLC. Enter the tax classification"),
        "{llc}"
    );
    assert_eq!(
        label("Boxes3a-b_ReadOrder[0].c1_1[6]").as_deref(),
        Some("Other (see instructions)")
    );
    let name = label("f1_01[0]").unwrap_or_default();
    assert!(name.starts_with("1 Name of entity/individual"), "{name}");
    assert_eq!(
        label("Address_ReadOrder[0].f1_08[0]").as_deref(),
        Some("6 City, state, and ZIP code")
    );
    assert_eq!(
        label("f1_09[0]").as_deref(),
        Some("Requester\u{2019}s name and address (optional)")
    );
    assert_eq!(label("f1_11[0]").as_deref(), Some("Social security number"));
    assert_eq!(label("f1_12[0]"), None);
}

#[test]
fn real_w9_fills_text_and_a_checkbox_visibly_and_warns_what_the_rewrite_breaks() {
    let Some((bytes, document)) = open_fw9() else {
        return;
    };
    let values = std::collections::BTreeMap::from([
        (w9("f1_01[0]"), FieldValue::Text("Jane Q. Example".into())),
        (
            w9("Address_ReadOrder[0].f1_07[0]"),
            FieldValue::Text("123 Main Street".into()),
        ),
        (w9("f1_11[0]"), FieldValue::Text("123".into())),
        (
            w9("Boxes3a-b_ReadOrder[0].c1_1[0]"),
            FieldValue::Checked(true),
        ),
    ]);
    let (output, report) = document.fill_form(&values).unwrap();
    assert_eq!(report.filled.len(), values.len(), "{report:?}");
    for field in &report.filled {
        let expected = match &values[&field.name] {
            FieldValue::Text(text) => text.clone(),
            FieldValue::Checked(checked) => checked.to_string(),
            other => panic!("the W-9 fill uses text and checkboxes: {other:?}"),
        };
        assert_eq!(
            field.read_back.as_deref(),
            Some(expected.as_str()),
            "{field:?}"
        );
        assert!(field.set_as_requested, "{field:?}");
        assert_eq!(field.visible_in_render, Some(true), "{field:?}");
    }
    let after = output.form_fields().unwrap();
    for (name, value) in &values {
        let field = after.iter().find(|field| &field.name == name).unwrap();
        let expected = match value {
            FieldValue::Text(text) => text.clone(),
            FieldValue::Checked(checked) => checked.to_string(),
            other => panic!("the W-9 fill uses text and checkboxes: {other:?}"),
        };
        assert_eq!(field.value.as_deref(), Some(expected.as_str()), "{name}");
    }
    // The W-9's on state is `/1`, not `/Yes`. Reading it as unchecked would
    // make a second fill click the box again and untick it.
    let ticked = w9("Boxes3a-b_ReadOrder[0].c1_1[0]");
    let (again, _) = output
        .fill_form(&std::collections::BTreeMap::from([(
            ticked.clone(),
            FieldValue::Checked(true),
        )]))
        .unwrap();
    let field = again.form_fields().unwrap();
    let field = field.iter().find(|field| field.name == ticked).unwrap();
    assert_eq!(field.value.as_deref(), Some("true"));
    assert_eq!(report.form.xfa, PdfXfa::Hybrid);
    assert_eq!(report.warnings.len(), 3, "{:?}", report.warnings);
    for phrase in [
        "XFA-aware viewers (Adobe Acrobat/Reader) may show the XFA data instead of the filled \
         AcroForm values",
        "invalidates the document's usage-rights (/Perms UR3) signature",
        "AppendOnly",
    ] {
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains(phrase)),
            "{phrase}: {:?}",
            report.warnings
        );
    }
    assert_eq!(document.bytes().unwrap(), bytes.as_slice());
    assert_eq!(document.revision().unwrap().content_hash, FW9_SHA256);
}

/// The reader shows `verification`, not the steps: the fill warnings must
/// reach it, once each however many fill steps raised them, without
/// failing a verified save.
#[test]
fn real_w9_fill_warnings_reach_the_edit_receipt_once_and_do_not_fail_it() {
    let Some((_, document)) = open_fw9() else {
        return;
    };
    let fill = |name: &str, value: &str| PdfOperation::FillForm {
        fields: std::collections::BTreeMap::from([(w9(name), FieldValue::Text(value.into()))]),
    };
    let (_, receipt) = document
        .apply(&PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![
                fill("f1_01[0]", "Jane Q. Example"),
                fill("f1_02[0]", "Example LLC"),
            ],
        })
        .unwrap();
    let warnings: Vec<&String> = receipt
        .steps
        .iter()
        .flat_map(|step| match step {
            PdfOperationOutcome::FillForm(report) => report.warnings.iter(),
            _ => panic!("only fill steps ran"),
        })
        .collect();
    assert_eq!(warnings.len(), 6, "both steps warn: {warnings:?}");
    let summary = &receipt.verification;
    assert_eq!(summary.form_warnings.len(), 3, "{summary:?}");
    assert!(warnings
        .iter()
        .all(|warning| summary.form_warnings.contains(warning)));
    assert!(summary.passed, "{summary:?}");
}

/// Changing one glyph of a filled W-9 field changes enough ink to see:
/// the refill's render agrees with the request.
#[test]
fn real_w9_one_glyph_change_is_seen() {
    let Some((_, document)) = open_fw9() else {
        return;
    };
    let zip = |value: &str| PdfTransaction {
        base_revision: None,
        actor: None,
        edits: vec![PdfOperation::FillForm {
            fields: std::collections::BTreeMap::from([(
                w9("Address_ReadOrder[0].f1_08[0]"),
                FieldValue::Text(value.into()),
            )]),
        }],
    };
    let (first, receipt) = document.apply(&zip("10001")).unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    let (_, receipt) = first.apply(&zip("10007")).unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
}

/// The live correction (run_cbb488d8 call 6) on a W-9 whose first fill
/// ticked a box: unticks, clears, a new classification and a changed city
/// all verify on the saved file, though its text widgets now carry the
/// appearances the first fill's click persisted.
#[test]
fn real_w9_correction_fill_from_the_live_run_passes() {
    let Some((_, document)) = open_fw9() else {
        return;
    };
    let transaction = |fields: Vec<(&str, FieldValue)>| PdfTransaction {
        base_revision: None,
        actor: None,
        edits: vec![PdfOperation::FillForm {
            fields: fields
                .into_iter()
                .map(|(name, value)| (w9(name), value))
                .collect(),
        }],
    };
    let text = |value: &str| FieldValue::Text(value.into());
    let (v01, receipt) = document
        .apply(&transaction(vec![
            ("Boxes3a-b_ReadOrder[0].c1_1[3]", FieldValue::Checked(true)),
            ("f1_01[0]", text("Glass Enterprises LLC")),
            ("Address_ReadOrder[0].f1_07[0]", text("1 Example St")),
            ("Address_ReadOrder[0].f1_08[0]", text("New York")),
            ("f1_09[0]", text("NY 10001")),
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    let boxes: Vec<String> = (0..=6)
        .map(|index| format!("Boxes3a-b_ReadOrder[0].c1_1[{index}]"))
        .collect();
    let mut correction: Vec<(&str, FieldValue)> = boxes
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), FieldValue::Checked(index == 5)))
        .collect();
    correction.extend([
        ("Boxes3a-b_ReadOrder[0].f1_03[0]", text("S")),
        ("Boxes3a-b_ReadOrder[0].f1_04[0]", text("")),
        ("Address_ReadOrder[0].f1_08[0]", text("New York, NY 10001")),
        ("f1_09[0]", text("")),
    ]);
    let (_, receipt) = v01.apply(&transaction(correction)).unwrap();
    let summary = &receipt.verification;
    assert!(summary.passed, "{summary:#?}");
    assert!(summary.fields_not_visible.is_empty(), "{summary:#?}");
}

#[test]
fn real_w9_refuses_a_value_longer_than_the_fields_max_len() {
    let Some((bytes, document)) = open_fw9() else {
        return;
    };
    let error = document
        .fill_form(&std::collections::BTreeMap::from([(
            w9("f1_11[0]"),
            FieldValue::Text("1234".into()),
        )]))
        .unwrap_err();
    assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
    assert!(error.message.contains(MAX_LENGTH_REFUSAL), "{error}");
    assert!(
        error.message.contains("(4 characters)") && error.message.contains("of 3"),
        "{error}"
    );
    assert_eq!(document.bytes().unwrap(), bytes.as_slice());
}

#[test]
fn a_plain_acroform_has_no_form_traits_to_warn_about() {
    let Some(form) = open_fixture("filled-form.pdf") else {
        return;
    };
    let traits = form.form_traits();
    assert_eq!(
        traits,
        PdfFormTraits {
            xfa: PdfXfa::None,
            usage_rights_signature: Some(false),
            sig_flags_append_only: Some(false),
        }
    );
    assert!(traits.fill_warnings().is_empty());
}

// ---------------------------------------------------------------------------
// One-off files: made once by outside software, never regenerated
// ---------------------------------------------------------------------------

fn one_off(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/pdf/one-off")
            .join(name),
    )
    .unwrap()
}

fn open_one_off(name: &str) -> Option<PdfDocument> {
    match PdfDocument::open(one_off(name)) {
        Ok(document) => Some(document),
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("UNVERIFIED GlassPDF one-off corpus: PDFium unavailable: {error}");
            None
        }
        Err(error) => panic!("one-off {name} failed: {error}"),
    }
}

const SELF_SIGNED: &str = "self-signed-cms-probe.pdf";
const RTL: &str = "rtl-arabic-hebrew.pdf";

/// `one-off/` holds exactly the files its manifest names, byte for byte,
/// and each records how it was made. These are not reproducible (an
/// ephemeral signing key, LibreOffice's timestamps), so the manifest and
/// its provenance are the record: `one-off/make.py` refuses to replace a
/// committed file without `--replace`. The signed probe must record that
/// OpenSSL verified its signature when it was made.
#[test]
fn committed_one_off_corpus_matches_its_manifest() {
    let manifest: serde_json::Value = serde_json::from_slice(&one_off("manifest.json")).unwrap();
    let manifest = manifest.as_object().unwrap();
    let on_disk =
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/one-off"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".pdf"))
            .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        on_disk,
        manifest.keys().cloned().collect(),
        "every one-off PDF has a manifest entry and every entry a file"
    );
    for name in [SELF_SIGNED, RTL] {
        assert!(on_disk.contains(name), "{name} missing: {on_disk:?}");
    }
    for (name, entry) in manifest {
        let bytes = one_off(name);
        assert_eq!(
            bytes.len() as u64,
            entry["bytes"].as_u64().unwrap(),
            "{name}"
        );
        assert_eq!(
            PdfRevision::of(&bytes).content_hash,
            entry["sha256"].as_str().unwrap(),
            "{name} changed: one-off files are never regenerated silently (make.py --replace)"
        );
        let provenance = &entry["provenance"];
        for field in ["what", "made_by", "made_on"] {
            assert!(
                provenance[field]
                    .as_str()
                    .is_some_and(|value| !value.is_empty()),
                "{name} provenance lacks {field}"
            );
        }
    }
    assert_eq!(
        manifest[SELF_SIGNED]["provenance"]["openssl_verify_at_generation"],
        "CMS Verification successful"
    );
}

/// The `/ByteRange [0 a b c]` of a single-revision signed file.
fn byte_range(bytes: &[u8]) -> [usize; 4] {
    let pattern = regex::bytes::Regex::new(r"/ByteRange \[(\d+) (\d+) (\d+) (\d+)\]").unwrap();
    let captures = pattern.captures(bytes).expect("a /ByteRange");
    std::array::from_fn(|index| {
        std::str::from_utf8(&captures[index + 1])
            .unwrap()
            .parse()
            .unwrap()
    })
}

/// One edit through the op's own public method, the path beside
/// `PdfDocument::apply`. Exhaustive over `PdfOperation`: a new op does not
/// compile until its direct write joins the signed refusal below.
fn direct_write(document: &PdfDocument, edit: &PdfOperation) -> Result<PdfDocument, PdfError> {
    match edit {
        PdfOperation::Overlay { operations } => document.overlay(operations).map(|(out, _)| out),
        PdfOperation::FillForm { fields } => document.fill_form(fields).map(|(out, _)| out),
        PdfOperation::Rotate { degrees, pages } => document
            .rotate(*degrees, pages.as_deref())
            .map(|(out, _)| out),
        PdfOperation::Annotate { annotations } => {
            document.annotate(annotations).map(|(out, _)| out)
        }
        PdfOperation::RemoveAnnotations { targets } => {
            document.remove_annotations(targets).map(|(out, _)| out)
        }
        PdfOperation::UpdateAnnotations { updates } => {
            document.update_annotations(updates).map(|(out, _)| out)
        }
        PdfOperation::DeletePages { pages } => document.delete_pages(pages).map(|(out, _)| out),
        PdfOperation::ReorderPages { order } => document.reorder_pages(order).map(|(out, _)| out),
        PdfOperation::InsertBlankPages {
            after,
            count,
            width_points,
            height_points,
        } => document
            .insert_blank_pages(*after, *count, *width_points, *height_points)
            .map(|(out, _)| out),
        PdfOperation::Crop { pages, rect } => {
            document.crop(*rect, pages.as_deref()).map(|(out, _)| out)
        }
        PdfOperation::Flatten { pages } => document.flatten(pages.as_deref()).map(|(out, _)| out),
        PdfOperation::Watermark(watermark) => document.watermark(watermark).map(|(out, _)| out),
        PdfOperation::StampImage(stamp) => document.stamp_image(stamp).map(|(out, _)| out),
        PdfOperation::Redact(redact) => document.redact(redact).map(|(out, _)| out),
    }
}

/// A cryptographically valid signature, not a placeholder: `one-off/make.py`
/// signed every byte but `/Contents` with a detached CMS SignedData from the
/// OpenSSL CLI, and OpenSSL verified it (the manifest records it; `make.py
/// verify` repeats it). It is a self-signed probe, not a file from signing
/// software: README row 5 (Acrobat-signed) is still not run.
///
/// Every op kind (`testing::representative_edits`, locked to
/// `PdfOperation`'s variants) is refused through its own method and through
/// a transaction, as are split and merge, and the path adapter publishes
/// nothing. The control proves the signature is the only reason: the same
/// bytes with the widget's `/V` renamed (so no signature value) accept
/// every one of those edits. The removal and update of an existing
/// annotation address the representative note, which the probe lacks, so
/// their control also carries it ([`with_representative_note`]); on the
/// signed probe they refuse as signed, not as a missing target, because the
/// refusal comes before any target is resolved. Deleting page 2 and
/// swapping two pages need a second page, so their control gains a blank
/// one; the signed probe refuses them as signed before reading the page
/// list, which names a page it lacks.
#[test]
fn a_cryptographically_signed_pdf_refuses_every_rewrite() {
    let bytes = one_off(SELF_SIGNED);
    let Some(signed) = open_one_off(SELF_SIGNED) else {
        return;
    };
    let [start, before_contents, after_contents, tail] = byte_range(&bytes);
    assert_eq!(start, 0);
    assert_eq!(
        after_contents + tail,
        bytes.len(),
        "the range covers the file's end"
    );
    assert_eq!(bytes[before_contents], b'<');
    assert_eq!(bytes[after_contents - 1], b'>');
    let contents = std::str::from_utf8(&bytes[before_contents + 1..after_contents - 1]).unwrap();
    let contents = (0..contents.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&contents[at..at + 2], 16).unwrap())
        .collect::<Vec<_>>();
    // CMS SignedData: a DER SEQUENCE naming OID 1.2.840.113549.1.7.2.
    let signed_data_oid = [
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02,
    ];
    assert_eq!(contents[0], 0x30);
    assert!(contains_bytes(&contents[..32], &signed_data_oid));
    {
        let _guard = crate::operation_guard();
        let signatures = signed.inner().signatures();
        assert_eq!(signatures.len(), 1);
        assert_eq!(
            signatures.get(0).unwrap().bytes(),
            contents,
            "PDFium reads the signed /Contents"
        );
        assert!(crate::pdfium::has_signature_values(signed.inner()));
    }
    let capabilities = signed.capabilities().unwrap();
    assert!(!capabilities.edits && !capabilities.annotations);
    assert!(signed
        .plain_text()
        .unwrap()
        .contains("every rewrite must refuse"));
    assert!(ink(&raster_of(&signed, 1, 300)) > 0);

    // The control: the widget's `/V` renamed to `/X`, same length, so the
    // xref holds and nothing else changes.
    let value = bytes
        .windows(8)
        .position(|window| window == b"/V 9 0 R")
        .unwrap();
    let mut unsigned_bytes = bytes.clone();
    unsigned_bytes[value + 1] = b'X';
    // The representative image stamp resolves its asset through these.
    let hooks = crate::testing::representative_hooks();
    let unsigned = PdfDocument::open_with_hooks(unsigned_bytes.clone(), hooks.clone()).unwrap();
    assert!(unsigned.capabilities().unwrap().edits);
    let noted =
        PdfDocument::open_with_hooks(with_representative_note(unsigned_bytes), hooks).unwrap();
    let (paged, _) = unsigned.insert_blank_pages(1, 1, None, None).unwrap();
    // Redaction refuses form fields, and the probe's signature widget is
    // one: its control is flattened first.
    let (flat, _) = unsigned.flatten(None).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join(SELF_SIGNED);
    std::fs::write(&source, &bytes).unwrap();
    let edits = crate::testing::representative_edits();
    assert_eq!(edits.len(), crate::testing::kinds().len());
    for (kind, edit) in edits {
        let unsigned = match kind {
            PdfOperationKind::RemoveAnnotations | PdfOperationKind::UpdateAnnotations => &noted,
            PdfOperationKind::DeletePages | PdfOperationKind::ReorderPages => &paged,
            PdfOperationKind::Redact => &flat,
            _ => &unsigned,
        };
        direct_write(unsigned, &edit)
            .unwrap_or_else(|error| panic!("{kind:?} fails unsigned: {error}"));
        let error = direct_write(&signed, &edit).unwrap_err();
        assert_eq!(
            error.kind,
            PdfErrorKind::SignedRewriteRefused,
            "{kind:?}: {error}"
        );
        let transaction = |document: &PdfDocument| PdfTransaction {
            base_revision: Some(document.revision().unwrap().clone()),
            actor: None,
            edits: vec![edit.clone()],
        };
        unsigned
            .apply(&transaction(unsigned))
            .unwrap_or_else(|error| panic!("{kind:?} transaction fails unsigned: {error}"));
        let error = signed.apply(&transaction(&signed)).unwrap_err();
        assert_eq!(
            error.kind,
            PdfErrorKind::SignedRewriteRefused,
            "{kind:?}: {error}"
        );
        let output = dir.path().join(format!("{kind:?}.pdf"));
        let error =
            crate::test_support::files::apply(&source, &output, &transaction(&signed)).unwrap_err();
        assert_eq!(
            error.kind,
            PdfErrorKind::SignedRewriteRefused,
            "{kind:?}: {error}"
        );
        assert!(
            !output.exists(),
            "{kind:?}: a refused write publishes nothing"
        );
    }
    assert_eq!(unsigned.split().unwrap().0.len(), 1);
    assert_eq!(
        signed.split().unwrap_err().kind,
        PdfErrorKind::SignedRewriteRefused
    );
    assert!(PdfDocument::merge(&[&unsigned, &unsigned]).is_ok());
    for parts in [[&unsigned, &signed], [&signed, &unsigned]] {
        assert_eq!(
            PdfDocument::merge(&parts).unwrap_err().kind,
            PdfErrorKind::SignedRewriteRefused
        );
    }
    assert_eq!(signed.bytes().unwrap(), bytes.as_slice());
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
}

/// `bytes` with a sticky note on page 1 named
/// [`crate::testing::REPRESENTATIVE_NOTE_ID`], written through PDFium
/// directly: the target the representative removal and update address.
fn with_representative_note(bytes: Vec<u8>) -> Vec<u8> {
    use pdfium_render::prelude::PdfPageAnnotationCommon as _;
    let _guard = crate::operation_guard();
    let document = crate::backend::open_bytes(bytes, None).unwrap();
    {
        let mut page = document.pages().get(0).unwrap();
        let mut note = page
            .annotations_mut()
            .create_text_annotation("Probe note")
            .unwrap();
        // (bottom, left, top, right)
        note.set_bounds(pdfium_render::prelude::PdfRect::new_from_values(
            700.0, 500.0, 720.0, 520.0,
        ))
        .unwrap();
        note.set_name(crate::testing::REPRESENTATIVE_NOTE_ID)
            .unwrap();
        note.close();
    }
    document.save_to_bytes().unwrap()
}

/// LibreOffice's own export of one Hebrew and one Arabic paragraph, set in
/// the Noto faces it bundles. Measured 2026-09-29 against the local
/// PDFium: the text layer is in LOGICAL order (the order the words were
/// typed, as a reader of the language reads them), with Arabic as its base
/// letters, not presentation forms; the first word of each line is drawn
/// right of the second (visual right-to-left). Search takes the logical
/// spelling and finds nothing for the reversed one. Overlay text in either
/// script is refused by name: the embedded Inter face has neither.
#[test]
fn a_real_rtl_export_reads_in_logical_order_and_refuses_overlay_it_cannot_draw() {
    let Some(document) = open_one_off(RTL) else {
        return;
    };
    assert_eq!(
        document.fonts(usize::MAX).unwrap().fonts,
        [
            "LiberationSans",
            "NotoSansArabic-Regular",
            "NotoSansHebrew-Regular"
        ]
        .map(|name| PdfFontUsage {
            name: name.into(),
            embedded: true
        })
        .to_vec()
    );
    let layer = document.text_layer(1).unwrap();
    assert_eq!(
        layer.text,
        "GlassPDF RTL probe\r\n\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{5E2}\u{5D5}\u{5DC}\u{5DD}\r\n\
         \u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}"
    );
    assert_eq!(
        layer
            .spans
            .iter()
            .map(|span| span.span.text.as_str())
            .collect::<Vec<_>>(),
        ["GlassPDF RTL probe", "שלום", "עולם", "مرحبا", "بالعالم"]
    );
    let hit = |query: &str| {
        let hits = document.search(query, 10).unwrap();
        assert_eq!(hits.len(), 1, "{query}: {hits:?}");
        assert_eq!(hits[0].page_number, 1);
        hits[0].bboxes[0]
    };
    for (first, second) in [("שלום", "עולם"), ("مرحبا", "عالم")] {
        let (first, second) = (hit(first), hit(second));
        assert!(first[0] > second[2], "{first:?} is right of {second:?}");
    }
    for reversed in ["םולש", "ابحرم"] {
        assert!(
            document.search(reversed, 10).unwrap().is_empty(),
            "{reversed}"
        );
    }
    assert!(ink(&raster_of(&document, 1, 612)) > 0);

    for text in ["שלום", "مرحبا"] {
        let overlay = OverlayOp::Text(OverlayText {
            page: 1,
            x: 72.0,
            y: 500.0,
            text: text.to_string(),
            size: 12.0,
            align: OverlayAlign::Left,
        });
        let error = document.overlay(&[overlay]).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.starts_with(MISSING_GLYPH_REFUSAL), "{error}");
        // Every character is named, by itself and its code point.
        for ch in text.chars() {
            let named = format!("{ch:?} (U+{:04X})", u32::from(ch));
            assert!(
                error.message.contains(&named),
                "{named} missing from: {error}"
            );
        }
    }
    assert_eq!(document.bytes().unwrap(), one_off(RTL).as_slice());
}
