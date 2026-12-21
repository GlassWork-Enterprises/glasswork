//! Writer outputs for a third-party viewer to judge (pdf-07, pdf-31).
//!
//! GlassPDF's own receipts say what PDFium sees in a saved file. Only another
//! viewer can say whether the rest of the world agrees, so this opt-in test
//! writes one file per writer output into `GLASSPDF_NATIVE_OUT`, next to
//! GlassPDF's own render of each page and an `index.json` holding every
//! output's SHA-256, the edit, the receipt's predictions and, for redaction
//! and crop, the strings a viewer's Find and selection must (not) return. A
//! person or a script then opens each file in the viewer and records what it
//! shows against those predictions. Nothing here asserts viewer behavior;
//! the evidence file records it.
//!
//! Everything it uses is this crate's: the writers' public surface,
//! `write::tests::acroform_fixture`, `test_support::{text_pdf, files,
//! bound_dylib_sha256}`, `testing` and the committed fixtures. The
//! user-password probe's documented test password plays the host's.

use super::write::annotation_label;
use super::write::tests::acroform_fixture;
use super::*;
use crate::test_support::files::{annotations, merge, page_content, split};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NATIVE_OUT: &str = "GLASSPDF_NATIVE_OUT";
/// Wide enough to compare against a viewer window, cheap to write.
const RENDER_WIDTH_PX: u32 = 600;

struct Bundle {
    dir: PathBuf,
    outputs: Vec<serde_json::Value>,
}

impl Bundle {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Copy a committed fixture into the bundle, so neither the writers nor
    /// the viewer ever open the committed file.
    fn copy_fixture(&self, relative: &str) -> PathBuf {
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/pdf")
            .join(relative);
        let to = self.path(&format!(
            "source-{}",
            from.file_name().unwrap().to_string_lossy()
        ));
        std::fs::copy(&from, &to).unwrap();
        to
    }

    /// Render every page of `file` with GlassPDF and record the output.
    fn record(&mut self, file: &Path, op: &str, sources: &[&Path], facts: serde_json::Value) {
        self.record_with(file, op, sources, facts, None)
    }

    /// [`record`](Self::record) for a file that opens only with `password`.
    fn record_with(
        &mut self,
        file: &Path,
        op: &str,
        sources: &[&Path],
        facts: serde_json::Value,
        password: Option<&str>,
    ) {
        let bytes = std::fs::read(file).unwrap();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let document = open(file, password);
        let pages = document
            .pages()
            .unwrap_or_else(|error| panic!("{name} does not reopen: {error}"))
            .len();
        let mut renders = Vec::new();
        for page in 1..=pages {
            let png = document.render_page(page, RENDER_WIDTH_PX).unwrap();
            let render = format!("{}.p{page}.glasspdf.png", name.trim_end_matches(".pdf"));
            std::fs::write(self.path(&render), png).unwrap();
            renders.push(render);
        }
        let sources: Vec<_> = sources
            .iter()
            .map(|source| {
                serde_json::json!({
                    "file": source.file_name().unwrap().to_string_lossy(),
                    "sha256": PdfRevision::of(&std::fs::read(source).unwrap()).content_hash,
                })
            })
            .collect();
        println!("NATIVE {name} pages={pages} op={op}");
        self.outputs.push(serde_json::json!({
            "file": name,
            "op": op,
            "sha256": PdfRevision::of(&bytes).content_hash,
            "bytes": bytes.len(),
            "pages": pages,
            "sources": sources,
            "glasspdf_renders": renders,
            "facts": facts,
        }));
    }

    /// One transaction through the same path the reader and `apply_pdf_edits` use,
    /// recorded with its receipt and what the saved file reads back.
    fn apply(&mut self, source: &Path, name: &str, op: &str, edit: PdfOperation) {
        self.apply_with(source, name, op, edit, None)
    }

    /// [`apply`](Self::apply) on a source that opens only with `password`,
    /// the host's: the output stays encrypted under it.
    fn apply_with(
        &mut self,
        source: &Path,
        name: &str,
        op: &str,
        edit: PdfOperation,
        password: Option<&str>,
    ) {
        let output = self.path(name);
        let document = open(source, password);
        // Bound to the revision it was read from, as an agent's edit is: a
        // removal or update by position needs it.
        let transaction = PdfTransaction {
            base_revision: Some(document.revision().unwrap().clone()),
            actor: Some("GlassPDF native bundle".into()),
            edits: vec![edit],
        };
        let (written, receipt) = document
            .apply(&transaction)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        std::fs::write(&output, written.bytes().unwrap()).unwrap();
        let saved = open(&output, password);
        let facts = serde_json::json!({
            "edit": transaction.edits[0],
            "predictions": predictions(&receipt),
            "receipt": receipt,
            "annotations_read_back": saved.annotations().unwrap(),
            "form_fields_read_back": saved.form_fields().unwrap(),
            "permissions": saved.permissions(),
        });
        self.record_with(&output, op, &[source], facts, password);
    }

    /// What a viewer's Find and its selection inside `select` (`{page,
    /// rect}` rows, PDF points) must show for the last output and its
    /// source: the evidence's redaction and crop checks read these.
    fn expect_in_viewer(&mut self, find: &[&str], select: serde_json::Value) {
        self.outputs.last_mut().unwrap()["facts"]["viewer_checks"] =
            serde_json::json!({"find": find, "select": select});
    }
}

/// `path` opened as a host would: with its password when it has one.
fn open(path: &Path, password: Option<&str>) -> PdfDocument {
    let bytes = std::fs::read(path).unwrap();
    match password {
        Some(password) => PdfDocument::open_with_password(
            bytes,
            PdfPassword::new(password.to_string()).unwrap(),
            Arc::new(SystemHooks),
        ),
        None => PdfDocument::open(bytes),
    }
    .unwrap_or_else(|error| panic!("{} does not open: {error}", path.display()))
}

/// What the receipt predicts a strict viewer shows, one row per target.
/// "visible": the saved bytes carry an appearance and GlassPDF's render
/// changed the target's rectangle. "blank": either check failed, so a
/// viewer that draws only `/AP` (or only what PDFium drew) may show nothing.
/// "rotated": each turned page's `/Rotate` grew by `degrees`, which the
/// viewer's own page rotation of source and output can confirm. "pages
/// follow page_map" and "cropped": the viewer's page order and visible
/// area.
fn predictions(receipt: &PdfEditReceipt) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for step in &receipt.steps {
        match step {
            PdfOperationOutcome::Annotate(report) => {
                for outcome in &report.annotations {
                    let predicted = match (&outcome.visible_in_render, outcome.has_appearance) {
                        (AnnotationVisibility::NotApplicable { .. }, _) => "not_applicable",
                        (AnnotationVisibility::Visible, true) => "visible",
                        _ => "blank",
                    };
                    rows.push(serde_json::json!({
                        "target": format!("{:?} {}", outcome.kind, outcome.id),
                        "predicted": predicted,
                        "has_appearance": outcome.has_appearance,
                        "visible_in_render": outcome.visible_in_render,
                        "listed_without_appearance": receipt
                            .verification
                            .annotations_without_appearance
                            .contains(&outcome.id),
                    }));
                }
            }
            PdfOperationOutcome::FillForm(report) => {
                for field in &report.filled {
                    rows.push(serde_json::json!({
                        "target": format!("field {}", field.name),
                        "predicted": match (
                            field.visible_in_render,
                            field
                                .read_back
                                .as_deref()
                                .is_some_and(|value| !value.is_empty() && value != "false"),
                        ) {
                            (Some(true), true) => "visible",
                            (Some(true), false) => "blank",
                            (Some(false), _) => "render disagrees",
                            (None, _) => "unverified",
                        },
                        "read_back": field.read_back,
                    }));
                }
            }
            PdfOperationOutcome::Overlay(report) => {
                for placement in &report.placements {
                    rows.push(serde_json::json!({
                        "target": format!("overlay text {:?}", placement.text),
                        "predicted": if report.texts_missing.contains(&placement.text) {
                            "blank"
                        } else {
                            "visible"
                        },
                        "bounds": placement.bounds,
                        "collisions": placement.collisions.len(),
                    }));
                }
            }
            PdfOperationOutcome::Rotate(report) => rows.push(serde_json::json!({
                "target": match &report.pages {
                    Some(pages) => format!("pages {pages:?} rotated {} degrees", report.degrees),
                    None => format!("every page rotated {} degrees", report.degrees),
                },
                "predicted": "rotated",
                "degrees": report.degrees,
                "pages": report.page_count,
            })),
            PdfOperationOutcome::DeletePages(report)
            | PdfOperationOutcome::ReorderPages(report)
            | PdfOperationOutcome::InsertBlankPages(report) => rows.push(serde_json::json!({
                "target": "page order",
                "predicted": "pages follow page_map",
                "page_map": report.page_map,
                "pages": report.page_count_after,
            })),
            PdfOperationOutcome::Crop(report) => rows.push(serde_json::json!({
                "target": format!("crop to {:?}", report.rect),
                "predicted": "cropped",
                "text_outside_crop_retained": report.text_outside_crop_retained,
            })),
            PdfOperationOutcome::Flatten(report) => {
                for page in &report.pages_checked {
                    rows.push(serde_json::json!({
                        "target": format!("page {} flattened", page.page),
                        "predicted": if page.as_expected { "flattened" } else { "not flattened" },
                        "fields_flattened": report.fields_flattened,
                        "annotations_left": page.annotations_left,
                        "pixels_lost": page.pixels_lost,
                    }));
                }
            }
            PdfOperationOutcome::RemoveAnnotations(report) => {
                for removal in &report.removed {
                    rows.push(serde_json::json!({
                        "target": format!("removed {}", annotation_label(&removal.removed)),
                        "predicted": if removal.removed_from_listing { "absent" } else { "listed" },
                        "rect": removal.removed.rect,
                        "popup_removed": removal.popup.is_some(),
                    }));
                }
            }
            PdfOperationOutcome::Watermark(report) => {
                for placement in &report.placements {
                    rows.push(serde_json::json!({
                        "target": format!(
                            "{:?} watermark {:?} on page {}",
                            report.layer, report.text, placement.page
                        ),
                        "predicted": match placement.visible_in_render {
                            Some(true) => "visible",
                            Some(false) => "hidden",
                            None => "unverified",
                        },
                        "bounds": placement.bounds,
                        "occluded_text": placement.occluded_text,
                    }));
                }
            }
            PdfOperationOutcome::StampImage(report) => rows.push(serde_json::json!({
                "target": format!("image {} on page {}", report.asset, report.page),
                "predicted": match report.visible_in_render {
                    Some(true) => "visible",
                    Some(false) => "blank",
                    None => "unverified",
                },
                "placed_bounds": report.placed_bounds,
            })),
            PdfOperationOutcome::Redact(report) => {
                for area in &report.areas {
                    rows.push(serde_json::json!({
                        "target": format!("redaction on page {} at {:?}", area.page, area.rect),
                        "predicted": "filled, nothing selectable inside",
                        "verification": report.verification.status,
                    }));
                }
            }
            PdfOperationOutcome::UpdateAnnotations(report) => {
                for outcome in &report.updated {
                    rows.push(serde_json::json!({
                        "target": format!("updated {}", annotation_label(&outcome.before)),
                        "predicted": if outcome.updated_as_requested { "updated" } else { "unchanged" },
                        "contents_read_back": outcome.contents_read_back,
                        "author_read_back": outcome.author_read_back,
                    }));
                }
            }
        }
    }
    rows
}

fn annotation(json: serde_json::Value) -> PdfOperation {
    PdfOperation::Annotate {
        annotations: vec![serde_json::from_value(json).unwrap()],
    }
}

/// One annotation of each writer kind on a text page. Text markups target
/// the fixture's own words, the way an agent would.
fn linked_annotations() -> serde_json::Value {
    serde_json::json!([
        {"kind": "sticky_note", "page": 1, "at": [200, 200], "contents": "Native sticky probe"},
        {"kind": "highlight", "page": 1, "text": "linked fixture", "contents": "Native highlight probe"},
        {"kind": "underline", "page": 1, "text": "Jump to page two"},
        {"kind": "strikeout", "page": 1, "text": "GlassPDF"},
        {"kind": "square", "page": 1, "rect": [40, 150, 160, 250], "contents": "Native square probe"},
        {"kind": "free_text", "page": 1, "rect": [40, 60, 260, 120], "contents": "Native free text probe", "size": 14},
        {"kind": "link", "page": 1, "rect": [40, 260, 200, 290], "url": "https://example.com/glasspdf-native"}
    ])
}

/// The same kinds on an image-only page, where markups need explicit
/// rectangles. Markups sit on the blue quadrant (a multiply-blended yellow
/// is invisible over red, green and yellow), the square on the yellow one.
fn scan_annotations() -> serde_json::Value {
    serde_json::json!([
        {"kind": "sticky_note", "page": 1, "at": [40, 330], "contents": "Native sticky probe"},
        {"kind": "highlight", "page": 1, "rects": [[30, 40, 120, 70]]},
        {"kind": "underline", "page": 1, "rects": [[30, 100, 120, 130]]},
        {"kind": "strikeout", "page": 1, "rects": [[30, 140, 120, 170]]},
        {"kind": "square", "page": 1, "rect": [180, 40, 270, 150]},
        {"kind": "free_text", "page": 1, "rect": [160, 250, 290, 300], "contents": "Scan free text", "size": 14},
        {"kind": "link", "page": 1, "rect": [20, 250, 130, 300], "url": "https://example.com/glasspdf-native"}
    ])
}

/// `generated/encrypted-user.pdf`'s user password, documented in the
/// fixtures README; the bundle plays the host that holds it.
const ENCRYPTED_USER_PASSWORD: &str = "glasspdf";
/// Around `SSN 431-78-2290` (Helvetica 12 at 72, 670), whole.
const SSN_AREA: [f32; 4] = [66.0, 662.0, 200.0, 684.0];
/// Around the overlaid `Confidential 7731` (Inter 12 at 72, 400), whole.
const CID_AREA: [f32; 4] = [66.0, 392.0, 200.0, 416.0];

/// A Letter page in Helvetica/WinAnsi, one text object per line:
/// `Account holder: Jane Example` at (72, 700), `SSN 431-78-2290` at
/// (72, 670) and `Keep this line` at (72, 640).
fn redaction_letter() -> Vec<u8> {
    testing::assemble_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
        testing::stream(
            "BT /F1 12 Tf 72 700 Td (Account holder: Jane Example) Tj ET \
             BT /F1 12 Tf 72 670 Td (SSN 431-78-2290) Tj ET \
             BT /F1 12 Tf 72 640 Td (Keep this line) Tj ET",
        ),
    ])
}

/// One black redaction area on page 1 that refuses straddling objects.
fn redaction(rect: [f32; 4]) -> RedactOp {
    RedactOp {
        areas: vec![RedactArea { page: 1, rect }],
        fill: [0, 0, 0],
        text_policy: StraddlePolicy::Refuse,
        graphics_policy: StraddlePolicy::Refuse,
    }
}

#[test]
#[ignore = "writes a native-viewer bundle into GLASSPDF_NATIVE_OUT; see fixtures/pdf/README.md"]
fn native_preview_bundle() {
    let dir = PathBuf::from(std::env::var(NATIVE_OUT).unwrap_or_else(|_| {
        panic!("set {NATIVE_OUT} to an empty or missing directory for the bundle")
    }));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(
        std::fs::read_dir(&dir).unwrap().next().is_none(),
        "{} is not empty; the bundle never mixes runs",
        dir.display()
    );
    let mut bundle = Bundle {
        dir,
        outputs: Vec::new(),
    };

    let linked = bundle.copy_fixture("generated/linked-annotated.pdf");
    let scan = bundle.copy_fixture("generated/scan.pdf");
    for (source, tag, ops) in [
        (&linked, "linked", linked_annotations()),
        (&scan, "scan", scan_annotations()),
    ] {
        for op in ops.as_array().unwrap() {
            let kind = op["kind"].as_str().unwrap();
            let name = format!("annotate-{kind}-{tag}.pdf");
            bundle.apply(
                source,
                &name,
                &format!("annotate {kind}"),
                annotation(op.clone()),
            );
        }
    }

    for need_appearances in [true, false] {
        let scratch = tempfile::tempdir().unwrap();
        let form = bundle.path(&format!("source-acroform-na-{need_appearances}.pdf"));
        std::fs::copy(acroform_fixture(scratch.path(), need_appearances), &form).unwrap();
        let fields = BTreeMap::from([
            (
                "name".to_string(),
                FieldValue::Text("Native Fill Probe".into()),
            ),
            ("agree".to_string(), FieldValue::Checked(true)),
        ]);
        bundle.apply(
            &form,
            &format!("fill-acroform-na-{need_appearances}.pdf"),
            &format!("fill_form text + checkbox, NeedAppearances {need_appearances}"),
            PdfOperation::FillForm { fields },
        );
    }

    let w9 = bundle.copy_fixture("real/fw9.pdf");
    let page1 = "topmostSubform[0].Page1[0].";
    let fields = BTreeMap::from([
        (
            format!("{page1}f1_01[0]"),
            FieldValue::Text("Jane Q. Example".into()),
        ),
        (
            format!("{page1}Address_ReadOrder[0].f1_07[0]"),
            FieldValue::Text("123 Main Street".into()),
        ),
        (format!("{page1}f1_11[0]"), FieldValue::Text("123".into())),
        (
            format!("{page1}Boxes3a-b_ReadOrder[0].c1_1[0]"),
            FieldValue::Checked(true),
        ),
    ]);
    bundle.apply(
        &w9,
        "fill-fw9.pdf",
        "fill_form three text fields (one comb) + one /1 checkbox on the IRS W-9",
        PdfOperation::FillForm { fields },
    );

    // A flat form: the overlay lands right of the label page_content reports.
    let flat = bundle.path("source-flat.pdf");
    std::fs::write(
        &flat,
        crate::test_support::text_pdf("Flat form", "Account Number:\nAgree:"),
    )
    .unwrap();
    let label = page_content(&flat.to_string_lossy(), 1)
        .unwrap()
        .text_spans
        .into_iter()
        .find(|span| span.text.contains("Account Number"))
        .expect("the flat form's label")
        .bbox;
    let overlay_ops: Vec<OverlayOp> = serde_json::from_value(serde_json::json!([
        {"kind": "text", "page": 1, "x": label[2] + 6.0, "y": label[1] + 1.0, "text": "U1234-OVERLAY", "size": 11},
        {"kind": "rect", "page": 1, "rect": [label[2] + 3.0, label[1] - 3.0, label[2] + 110.0, label[3] + 3.0], "stroke_width": 1.0, "color": [0, 90, 200]}
    ]))
    .unwrap();
    bundle.apply(
        &flat,
        "overlay-flat.pdf",
        "overlay text + rect right of the 'Account Number:' label",
        PdfOperation::Overlay {
            operations: overlay_ops,
        },
    );
    bundle.outputs.last_mut().unwrap()["facts"]["label_bbox"] = serde_json::json!(label);

    bundle.apply(
        &linked,
        "rotate-90-linked.pdf",
        "rotate every page 90 degrees",
        PdfOperation::Rotate {
            degrees: 90,
            pages: None,
        },
    );

    // Watermarks and an image stamp (pdf-20): does the viewer draw a 20%
    // grey watermark translucent (some viewers ignore alpha on text), hide
    // a background one under scan.pdf's opaque image as the receipt
    // predicts, and show the stamped PNG upright where it was placed?
    let watermark = |layer: WatermarkLayer| {
        PdfOperation::Watermark(WatermarkOp {
            text: "NATIVE WATERMARK".into(),
            pages: None,
            size: 36.0,
            color: [128, 128, 128],
            opacity: 0.2,
            rotation_degrees: 45.0,
            layer,
        })
    };
    bundle.apply(
        &linked,
        "watermark-foreground-linked.pdf",
        "watermark 20% grey, 45 degrees, over the content of both pages",
        watermark(WatermarkLayer::Foreground),
    );
    bundle.apply(
        &scan,
        "watermark-background-scan.pdf",
        "background watermark under an opaque full-page image: predicted hidden",
        watermark(WatermarkLayer::Background),
    );
    let stamped = bundle.path("stamp-image-linked.pdf");
    let source = PdfDocument::open_with_hooks(
        std::fs::read(&linked).unwrap(),
        testing::representative_hooks(),
    )
    .unwrap();
    let (output, receipt) = source
        .apply(&PdfTransaction {
            base_revision: None,
            actor: Some("GlassPDF native bundle".into()),
            edits: vec![PdfOperation::StampImage(StampImageOp {
                page: 1,
                rect: [200.0, 300.0, 280.0, 340.0],
                asset: testing::REPRESENTATIVE_ASSET.into(),
                preserve_aspect: true,
            })],
        })
        .unwrap();
    std::fs::write(&stamped, output.bytes().unwrap()).unwrap();
    bundle.record(
        &stamped,
        "stamp_image a 40 x 20 PNG (dark blue left, orange right) in [200, 300, 280, 340]",
        &[&linked],
        serde_json::json!({"receipt": receipt, "predictions": predictions(&receipt)}),
    );

    // Page organization (pdf-19): an independent reader should see the
    // pages, their links and the outline where `page_map` puts them, a
    // crop's visible area, and one page turned.
    let outline = bundle.copy_fixture("generated/outline-metadata.pdf");
    for (source, name, op, edit) in [
        (
            &linked,
            "reorder-2-1-linked.pdf",
            "reorder_pages [2, 1]: the page-1 internal link follows its target to page 1",
            PdfOperation::ReorderPages { order: vec![2, 1] },
        ),
        (
            &outline,
            "reorder-3-1-2-outline.pdf",
            "reorder_pages [3, 1, 2]: outline entries follow their pages",
            PdfOperation::ReorderPages {
                order: vec![3, 1, 2],
            },
        ),
        (
            &outline,
            "delete-2-outline.pdf",
            "delete_pages [2]: two pages remain; the page-2 outline entry resolves to none",
            PdfOperation::DeletePages { pages: vec![2] },
        ),
        (
            &linked,
            "insert-blank-after-1-linked.pdf",
            "insert_blank_pages after 1: a blank page 2 the size of page 1",
            PdfOperation::InsertBlankPages {
                after: 1,
                count: 1,
                width_points: None,
                height_points: None,
            },
        ),
        (
            &linked,
            "crop-page-1-linked.pdf",
            "crop page 1 to [20, 330, 280, 370]: only the first line visible, the second kept",
            PdfOperation::Crop {
                pages: Some(vec![1]),
                rect: [20.0, 330.0, 280.0, 370.0],
            },
        ),
        (
            &outline,
            "rotate-page-2-outline.pdf",
            "rotate pages [2] by 90 degrees: pages 1 and 3 unturned",
            PdfOperation::Rotate {
                degrees: 90,
                pages: Some(vec![2]),
            },
        ),
    ] {
        bundle.apply(source, name, op, edit);
        if name.starts_with("crop-") {
            // Hidden, not removed: does the viewer still find the line?
            bundle.expect_in_viewer(
                &["GlassPDF linked fixture", "Jump to page two"],
                serde_json::json!([]),
            );
        }
    }

    let split_dir = bundle.path("split-linked");
    for part in split(&linked, &split_dir).unwrap() {
        let renamed = bundle.path(&format!(
            "split-linked-{}",
            part.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(&part, &renamed).unwrap();
        bundle.record(
            &renamed,
            "split linked-annotated.pdf",
            &[&linked],
            serde_json::json!({"annotations_read_back": annotations(&renamed).unwrap()}),
        );
    }
    std::fs::remove_dir(&split_dir).unwrap();

    let merged = bundle.path("merge-scan-linked.pdf");
    let page_count = merge(&[scan.clone(), linked.clone()], &merged).unwrap();
    bundle.record(
        &merged,
        "merge scan.pdf + linked-annotated.pdf",
        &[&scan, &linked],
        serde_json::json!({
            "page_count": page_count,
            "annotations_read_back": annotations(&merged).unwrap(),
        }),
    );

    // Owner permissions: the viewer opens the restricted source, and a
    // GlassPDF annotation written into it, which keeps /Encrypt and /P.
    let owner_only = bundle.copy_fixture("generated/encrypted-owner-only.pdf");
    bundle.record(
        &owner_only,
        "none: the committed owner-restricted probe, copied",
        &[&owner_only],
        serde_json::json!({
            "permissions": PdfDocument::open(std::fs::read(&owner_only).unwrap())
                .unwrap()
                .permissions(),
        }),
    );
    bundle.apply(
        &owner_only,
        "annotate-sticky_note-owner-only.pdf",
        "annotate sticky_note on the owner-restricted probe",
        annotation(serde_json::json!({
            "kind": "sticky_note", "page": 1, "at": [200, 200], "contents": "Owner-only probe"
        })),
    );

    // A user-password file (pdf-13, pdf-26): the copied probe, and a
    // sticky note written with the host's password, which keeps /Encrypt.
    // The viewer must prompt for both and open both with that password.
    let encrypted = bundle.copy_fixture("generated/encrypted-user.pdf");
    bundle.record_with(
        &encrypted,
        "none: the committed user-password probe, copied",
        &[&encrypted],
        serde_json::json!({}),
        Some(ENCRYPTED_USER_PASSWORD),
    );
    bundle.apply_with(
        &encrypted,
        "annotate-sticky_note-encrypted-user.pdf",
        "annotate sticky_note on the user-password probe, opened with the host's password",
        annotation(serde_json::json!({
            "kind": "sticky_note", "page": 1, "at": [200, 200], "contents": "Encrypted probe"
        })),
        Some(ENCRYPTED_USER_PASSWORD),
    );

    // Existing annotations (pdf-21): the fixture's own sticky note, which
    // carries no /AP, removed, and re-worded.
    let note = annotations(&linked)
        .unwrap()
        .into_iter()
        .find(|annotation| annotation.subtype == "Text")
        .expect("linked-annotated.pdf's sticky note");
    let target = AnnotationRef::Position {
        page: note.page,
        index: note.index,
    };
    bundle.apply(
        &linked,
        "remove-note-linked.pdf",
        "remove_annotations: the fixture's sticky note (no /AP), by position",
        PdfOperation::RemoveAnnotations {
            targets: vec![target.clone()],
        },
    );
    bundle.apply(
        &linked,
        "update-note-linked.pdf",
        "update_annotations: the fixture's sticky note re-worded and re-authored",
        PdfOperation::UpdateAnnotations {
            updates: vec![AnnotationUpdate {
                target,
                contents: Some("Native updated note".into()),
                author: Some("Native Bundle".into()),
            }],
        },
    );

    // Choice and radio fills, then flatten (pdf-22): the combo and list
    // box have no /AP under NeedAppearances; each radio widget has its own.
    let choice = bundle.copy_fixture("generated/choice-form.pdf");
    let fields = BTreeMap::from([
        (
            "Color".to_string(),
            FieldValue::Choice {
                choice: "Green".into(),
            },
        ),
        (
            "Size".to_string(),
            FieldValue::Choice {
                choice: "Large".into(),
            },
        ),
        (
            "Plan".to_string(),
            FieldValue::GroupOption { group_option: 2 },
        ),
    ]);
    bundle.apply(
        &choice,
        "fill-choice-radio.pdf",
        "fill_form combo Color=Green, list Size=Large, radio Plan option 2",
        PdfOperation::FillForm { fields },
    );
    let filled = bundle.path("fill-choice-radio.pdf");
    bundle.apply(
        &filled,
        "flatten-choice-radio.pdf",
        "flatten every page of the filled choice form",
        PdfOperation::Flatten { pages: None },
    );

    // Redaction (pdf-23). WinAnsi: Helvetica text the raw-byte check can
    // search, so all three checks can pass. CID: the same letter with a
    // line overlaid in the embedded Inter face (Identity-H), whose raw-byte
    // check cannot run, so the verdict is incomplete. A viewer's Find for
    // the removed text, and its selection inside the area, must come back
    // empty either way.
    let letter = bundle.path("source-redaction-letter.pdf");
    std::fs::write(&letter, redaction_letter()).unwrap();
    bundle.apply(
        &letter,
        "redact-winansi.pdf",
        "redact the Helvetica/WinAnsi line 'SSN 431-78-2290'",
        PdfOperation::Redact(redaction(SSN_AREA)),
    );
    bundle.expect_in_viewer(
        &["431-78-2290", "SSN", "Keep this line"],
        serde_json::json!([{"page": 1, "rect": SSN_AREA}]),
    );
    bundle.apply(
        &letter,
        "source-redaction-letter-cid.pdf",
        "overlay 'Confidential 7731' in Inter (CID, Identity-H) on the letter",
        PdfOperation::Overlay {
            operations: vec![OverlayOp::Text(OverlayText {
                page: 1,
                x: 72.0,
                y: 400.0,
                text: "Confidential 7731".into(),
                size: 12.0,
                align: OverlayAlign::Left,
            })],
        },
    );
    let cid = bundle.path("source-redaction-letter-cid.pdf");
    bundle.apply(
        &cid,
        "redact-cid.pdf",
        "redact the Inter (CID, Identity-H) line 'Confidential 7731'",
        PdfOperation::Redact(redaction(CID_AREA)),
    );
    bundle.expect_in_viewer(
        &["Confidential", "7731", "Keep this line"],
        serde_json::json!([{"page": 1, "rect": CID_AREA}]),
    );

    let index = serde_json::json!({
        "generated_by": "glasspdf_core::native_bundle::native_preview_bundle",
        "pdfium_dylib_sha256": super::test_support::bound_dylib_sha256(),
        "render_width_px": RENDER_WIDTH_PX,
        "outputs": bundle.outputs,
    });
    std::fs::write(
        bundle.path("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
    println!(
        "NATIVE BUNDLE {} outputs in {}",
        index["outputs"].as_array().unwrap().len(),
        bundle.dir.display()
    );
}
