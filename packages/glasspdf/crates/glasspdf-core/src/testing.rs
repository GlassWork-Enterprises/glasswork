//! Helpers the core's tests share with a host's tests: hand-built PDF
//! bytes, skip-or-fail handling for PDFium-backed results, the PDFium lock,
//! the prose check for a refusal to bind, and one representative edit of
//! every op kind with the document it is written for and the hooks that
//! resolve its image asset. Compiled for the core's own
//! tests and behind the `test-support` feature, which GlassWork enables for
//! its tests only (`[dev-dependencies]`). Not API: hidden from the docs and
//! free to change in any release.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{
    AnnotationOp, AnnotationRef, AnnotationUpdate, FieldValue, OverlayAlign, OverlayOp,
    OverlayText, PdfError, PdfErrorKind, PdfHooks, PdfOperation, PdfOperationKind, RedactArea,
    RedactOp, StampImageOp, StickyNoteOp, StraddlePolicy, TextMarkupOp, WatermarkLayer,
    WatermarkOp,
};

/// Serialize numbered objects (1-based, object 1 is the catalog) with a
/// classic xref table.
pub fn assemble_pdf(objects: &[String]) -> Vec<u8> {
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

/// A stream object with an empty dictionary around `content`.
pub fn stream(content: &str) -> String {
    format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// Skip (not fail) when the PDFium binding is unavailable.
pub fn pdfium_or_skip<T>(result: Result<T, PdfError>, what: &str) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("Skipping {what}: {error}");
            None
        }
        Err(error) => panic!("{what} failed: {error}"),
    }
}

/// For tests that expect a REFUSAL: an `Ok` is a failure (nothing was
/// refused); a `BackendUnavailable` error means the binding is missing and
/// the test skips; any other `Err` is the refusal under test, whose kind the
/// caller asserts. The earlier `.err().ok_or_else(|| "pdfium")` shape
/// inverted this and failed, rather than skipped, on a machine without
/// libpdfium.
pub fn refusal_or_skip<T: std::fmt::Debug>(
    result: Result<T, PdfError>,
    what: &str,
) -> Option<PdfError> {
    match result {
        Ok(value) => panic!("{what} should have been refused but produced {value:?}"),
        Err(error) if error.is_backend_unavailable() => {
            eprintln!("Skipping {what} (no PDFium): {error}");
            None
        }
        Err(error) => Some(error),
    }
}

/// The process's one PDFium lock, for a test that holds it around a call
/// (GlassWork's handle registry evicting under a caller's guard). Every
/// public read and write takes it itself.
pub fn operation_guard() -> parking_lot::ReentrantMutexGuard<'static, ()> {
    crate::backend::operation_guard()
}

/// Whether `error`, as prose, is the core's refusal to bind (the disable
/// switch or no library found) rather than PDFium rejecting a document. For
/// a host test that sees only a tool's text; a caller holding a
/// [`PdfError`] checks [`PdfError::is_backend_unavailable`] instead.
pub fn backend_unavailable(error: &str) -> bool {
    crate::backend::backend_unavailable(error)
}

/// A stream object whose dictionary opens with `dict_open` (no `>>`).
fn stream_with(dict_open: &str, content: &str) -> String {
    format!(
        "{dict_open} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// The document [`representative_edits`] are written for: two Letter
/// pages. Page 1 prints `Name:` and `Agree:` beside an AcroForm text field
/// `name` and a checkbox `agree` (NeedAppearances on, so a filled value
/// renders). Page 2 prints a line, draws one image and carries a URI link
/// and a sticky note (`/NM existing-note`, no `/AP`): the page an edit on
/// page 1 must leave alone, and the note the edits of an existing
/// annotation address.
pub fn representative_document() -> Vec<u8> {
    representative_bytes(true)
}

/// The document the redaction representative is written for, since
/// redaction refuses form fields: [`representative_document`] with no
/// AcroForm and no widgets on page 1 (their objects stay in the file,
/// orphaned, which the redaction's rebuild drops). Page 1 prints `Name:`
/// and `Agree:`; page 2 is the same.
pub fn representative_redaction_document() -> Vec<u8> {
    representative_bytes(false)
}

/// The document [`representative_edit`] of `kind` is written for.
pub fn representative_document_for(kind: PdfOperationKind) -> Vec<u8> {
    match kind {
        PdfOperationKind::Redact => representative_redaction_document(),
        _ => representative_document(),
    }
}

fn representative_bytes(with_form: bool) -> Vec<u8> {
    let (acroform, widgets) = if with_form {
        (" /AcroForm 6 0 R", " /Annots [7 0 R 8 0 R]")
    } else {
        ("", "")
    };
    let objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R{acroform} >>"),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]{widgets} \
             /Contents 5 0 R /Resources << /Font << /Helv 9 0 R >> >> >>"
        ),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [12 0 R 13 0 R] \
         /Contents 14 0 R /Resources << /Font << /Helv 9 0 R >> /XObject << /Im1 15 0 R >> >> >>"
            .to_string(),
        stream("BT /Helv 12 Tf 72 700 Td (Name:) Tj 0 -55 Td (Agree:) Tj ET"),
        "<< /Fields [7 0 R 8 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 9 0 R >> >> \
         /NeedAppearances true >>"
            .to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [150 690 400 715] /F 4 \
         /DA (/Helv 10 Tf 0 g) /P 3 0 R /MK << /BC [0 0 0] >> >>"
            .to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /Rect [130 640 150 660] /F 4 \
         /V /Off /AS /Off /P 3 0 R /MK << /BC [0 0 0] >> \
         /AP << /N << /Yes 10 0 R /Off 11 0 R >> >> >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        stream_with(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20]",
            "0 g 3 3 14 14 re f",
        ),
        stream_with("<< /Type /XObject /Subtype /Form /BBox [0 0 20 20]", ""),
        "<< /Type /Annot /Subtype /Link /Rect [72 690 280 715] /Border [0 0 0] \
         /A << /S /URI /URI (https://example.com/untouched) >> >>"
            .to_string(),
        "<< /Type /Annot /Subtype /Text /Rect [400 700 420 720] /F 4 \
         /Contents (Existing note) /T (Fixture) /NM (existing-note) >>"
            .to_string(),
        stream("BT /Helv 12 Tf 72 700 Td (Page two is never touched) Tj ET q 40 0 0 40 72 600 cm /Im1 Do Q"),
        stream_with(
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode",
            "FF000000FF000000FFFFFFFF>",
        ),
    ];
    assemble_pdf(&objects)
}

/// Every [`PdfOperationKind`], once. A lock in the core's tests holds it to
/// `PdfOperation`'s variants.
pub fn kinds() -> Vec<PdfOperationKind> {
    vec![
        PdfOperationKind::Overlay,
        PdfOperationKind::FillForm,
        PdfOperationKind::Rotate,
        PdfOperationKind::Annotate,
        PdfOperationKind::RemoveAnnotations,
        PdfOperationKind::UpdateAnnotations,
        PdfOperationKind::DeletePages,
        PdfOperationKind::ReorderPages,
        PdfOperationKind::InsertBlankPages,
        PdfOperationKind::Crop,
        PdfOperationKind::Flatten,
        PdfOperationKind::Watermark,
        PdfOperationKind::StampImage,
        PdfOperationKind::Redact,
    ]
}

/// The `/NM` of [`representative_document`]'s page-2 sticky note, which the
/// representative removal and update address.
pub const REPRESENTATIVE_NOTE_ID: &str = "existing-note";

/// One edit of `kind` that applies to [`representative_document`] and
/// passes its own verification there, touching page 1 only — except a
/// rotation, which touches both; the removal and update of the page-2 note
/// ([`REPRESENTATIVE_NOTE_ID`]) and the deletion of page 2, which touch
/// page 2 only; and the reorder (pages swapped) and the insertion of a
/// blank page after page 1, which touch neither and move page 2. Every
/// page edit but the deletion and the reorder applies to a one-page
/// document too. The image stamp names [`REPRESENTATIVE_ASSET`], so its
/// document must carry [`representative_hooks`]. The redaction is written
/// for [`representative_redaction_document`] instead (redaction refuses
/// form fields; [`representative_document_for`] picks the document for
/// each kind): it removes page 1's `Name:`. Exhaustive: a new kind needs
/// its representative here.
pub fn representative_edit(kind: PdfOperationKind) -> PdfOperation {
    match kind {
        PdfOperationKind::Overlay => PdfOperation::Overlay {
            operations: vec![OverlayOp::Text(OverlayText {
                page: 1,
                x: 300.0,
                y: 740.0,
                text: "Representative overlay".to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            })],
        },
        PdfOperationKind::FillForm => PdfOperation::FillForm {
            fields: BTreeMap::from([(
                "name".to_string(),
                FieldValue::Text("Representative".to_string()),
            )]),
        },
        PdfOperationKind::Rotate => PdfOperation::Rotate {
            degrees: 90,
            pages: None,
        },
        PdfOperationKind::Annotate => PdfOperation::Annotate {
            annotations: vec![
                AnnotationOp::StickyNote(StickyNoteOp {
                    page: 1,
                    at: [450.0, 600.0],
                    contents: "Representative note".to_string(),
                    author: "Representative".to_string(),
                    color: [255, 220, 60],
                }),
                AnnotationOp::Highlight(TextMarkupOp {
                    page: 1,
                    text: Some("Name:".to_string()),
                    occurrence: None,
                    rects: None,
                    color: None,
                    opacity: 1.0,
                    contents: None,
                    author: "Representative".to_string(),
                }),
            ],
        },
        PdfOperationKind::RemoveAnnotations => PdfOperation::RemoveAnnotations {
            targets: vec![note_ref()],
        },
        PdfOperationKind::UpdateAnnotations => PdfOperation::UpdateAnnotations {
            updates: vec![AnnotationUpdate {
                target: note_ref(),
                contents: Some("Representative update".to_string()),
                author: Some("Representative".to_string()),
            }],
        },
        PdfOperationKind::DeletePages => PdfOperation::DeletePages { pages: vec![2] },
        PdfOperationKind::ReorderPages => PdfOperation::ReorderPages { order: vec![2, 1] },
        PdfOperationKind::InsertBlankPages => PdfOperation::InsertBlankPages {
            after: 1,
            count: 1,
            width_points: None,
            height_points: None,
        },
        // Inside Letter, around page 1's labels and fields.
        PdfOperationKind::Crop => PdfOperation::Crop {
            pages: Some(vec![1]),
            rect: [36.0, 36.0, 576.0, 756.0],
        },
        // Page 1's text field and checkbox become page content.
        PdfOperationKind::Flatten => PdfOperation::Flatten {
            pages: Some(vec![1]),
        },
        // Across the middle of page 1, clear of its labels and fields.
        PdfOperationKind::Watermark => PdfOperation::Watermark(WatermarkOp {
            text: "Representative watermark".to_string(),
            pages: Some(vec![1]),
            size: 36.0,
            color: [128, 128, 128],
            opacity: 0.3,
            rotation_degrees: 45.0,
            layer: WatermarkLayer::Foreground,
        }),
        // Below page 1's checkbox, at the image's own 2:1 aspect.
        PdfOperationKind::StampImage => PdfOperation::StampImage(StampImageOp {
            page: 1,
            rect: [400.0, 560.0, 480.0, 600.0],
            asset: REPRESENTATIVE_ASSET.to_string(),
            preserve_aspect: true,
        }),
        // Around page 1's `Name:` label (Helvetica 12 at 72, 700).
        PdfOperationKind::Redact => PdfOperation::Redact(RedactOp {
            areas: vec![RedactArea {
                page: 1,
                rect: [66.0, 692.0, 116.0, 714.0],
            }],
            fill: [0, 0, 0],
            text_policy: StraddlePolicy::Refuse,
            graphics_policy: StraddlePolicy::Refuse,
        }),
    }
}

/// The reference the representative image stamp names.
pub const REPRESENTATIVE_ASSET: &str = "representative-stamp.png";

/// A 40 x 20 opaque PNG: its left half dark blue, its right half orange.
pub fn representative_png() -> Vec<u8> {
    let pixels = image::RgbImage::from_fn(40, 20, |x, _| {
        image::Rgb(if x < 20 {
            [20, 40, 160]
        } else {
            [240, 140, 20]
        })
    });
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(pixels)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("a PNG encodes");
    bytes
}

/// Hooks that resolve `assets` by exact reference and refuse any other,
/// with the system defaults for everything else: how a test hands the core
/// the image a stamp names.
pub struct TestAssets(pub BTreeMap<String, Vec<u8>>);

impl PdfHooks for TestAssets {
    fn resolve_asset(&self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, PdfError> {
        let bytes = self.0.get(reference).ok_or_else(|| {
            PdfError::new(
                PdfErrorKind::Io,
                format!("test host: no asset named {reference:?}"),
            )
        })?;
        if bytes.len() > max_bytes {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!("test host: {reference:?} is over {max_bytes} bytes"),
            ));
        }
        Ok(bytes.clone())
    }
}

/// Hooks that resolve [`REPRESENTATIVE_ASSET`] to [`representative_png`].
pub fn representative_hooks() -> Arc<dyn PdfHooks> {
    Arc::new(TestAssets(BTreeMap::from([(
        REPRESENTATIVE_ASSET.to_string(),
        representative_png(),
    )])))
}

fn note_ref() -> AnnotationRef {
    AnnotationRef::Id {
        id: REPRESENTATIVE_NOTE_ID.to_string(),
    }
}

/// [`representative_edit`] for every kind, keyed by it.
pub fn representative_edits() -> Vec<(PdfOperationKind, PdfOperation)> {
    kinds()
        .into_iter()
        .map(|kind| (kind, representative_edit(kind)))
        .collect()
}
