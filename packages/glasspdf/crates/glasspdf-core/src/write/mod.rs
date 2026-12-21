//! Retained-page writes: overlay, form fill, annotations, page organization,
//! watermarks, image stamps and redaction.
//!
//! Every write is a pure function of one revision: it opens a scratch copy of
//! the source bytes, mutates that, saves it, reopens what it saved and reports
//! what it could verify there. The source [`PdfDocument`] is never touched;
//! a host that wrote the output next to a source file can assert by hash
//! that the file is unchanged too. "Verified" means computed on the saved
//! bytes; where a check cannot run, the report says so instead of implying
//! a pass.
//!
//! Two honest limits, stated once:
//!
//! - Filling sets text fields through the field API and toggles checkboxes
//!   and radios through pdfium's own click path (GlassWork's one-method patch
//!   to pdfium-render, see `vendor/pdfium-render/PATCHES.md`), because the
//!   crate's `set_checked` writes names as strings and the box renders empty.
//!   Measured 2026-09-06: a text widget's appearance is regenerated on load
//!   only when the form sets `NeedAppearances`; without it the value is
//!   stored but a flat render is blank. So the fill report's
//!   `visible_in_render` is computed, not assumed: the saved page is rendered
//!   and each widget's rectangle compared against the same rectangle rendered
//!   from the source. When a visible guarantee matters — or the form has no
//!   fields at all, which is common — [`PdfDocument::overlay`] draws page
//!   content instead, is verified by text extraction, and reports any
//!   existing text it landed on.
//! - Saving is a full rewrite (`FPDF_SaveAsCopy`), not an incremental
//!   update. Untouched pages are preserved semantically, not byte-for-byte.
//!
//! Annotations add a third, stated in their own section: `free_text` is a
//! Stamp carrying a real text object (not an editable `/FreeText`; its text
//! is not in the selectable layer), internal-page links are refused, and
//! appearance streams come from pdfium's own generator, which runs when a
//! touched page is rendered once before the save.

use std::collections::BTreeMap;

use pdfium_render::prelude::PdfDocument as PdfiumDocument;
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use super::document::PdfWritePermission;
use super::{
    PdfDocument, PdfError, PdfErrorKind, PdfFormTraits, PdfHooks, PdfLimits, PdfRevision,
    MAX_LENGTH_REFUSAL, MISSING_GLYPH_REFUSAL,
};
// The submodules' moved `super::pdfium`, `super::PdfLinkTarget` and
// `super::PdfTextSpan` paths resolve through these.
use super::backend;
use super::{pdfium, PdfLinkTarget, PdfTextSpan};

mod annotation_edits;
mod annotations;
mod census;
mod field_labels;
mod flatten;
mod forms;
mod leak_scan;
mod overlay;
mod pages;
mod raster;
mod redact;
mod stamps;

pub use annotation_edits::*;
pub use annotations::*;
pub use census::*;
pub use flatten::*;
pub use forms::*;
pub use overlay::*;
pub use pages::*;
use raster::*;
pub use redact::*;
pub use stamps::*;

/// The face overlays are typeset in. Embedded as a subset by PDFium, so the
/// output never depends on the viewer's installed fonts.
const OVERLAY_FONT: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");

/// How many distinct unsupported characters a glyph refusal names before it
/// summarizes the rest as a count.
const GLYPH_REFUSAL_NAMES: usize = 12;

/// Refuse `text` when [`OVERLAY_FONT`] has no glyph for any of its
/// characters. PDFium places such a character as `.notdef` — nothing, or an
/// empty box — and the write still succeeds. Measured 2026-09-28 before this
/// check: an overlay of CJK text was published with only a `texts_missing`
/// entry that named no character, and a `free_text` stamp with one
/// ideograph verified as visible, fitting and passed. Checking the face's
/// cmap first turns that into a refusal naming every character, in
/// first-seen order, before anything is written.
fn refuse_missing_glyphs(what: &str, text: &str) -> Result<(), PdfError> {
    let face = ttf_parser::Face::parse(OVERLAY_FONT, 0).map_err(|error| {
        PdfError::backend(format!(
            "The embedded overlay face could not be read: {error}"
        ))
    })?;
    let mut missing = Vec::<char>::new();
    for ch in text.chars() {
        let drawable = face
            .glyph_index(ch)
            .is_some_and(|glyph| glyph != ttf_parser::GlyphId(0));
        if !drawable && !missing.contains(&ch) {
            missing.push(ch);
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let named = missing
        .iter()
        .take(GLYPH_REFUSAL_NAMES)
        .map(|ch| format!("{ch:?} (U+{:04X})", u32::from(*ch)))
        .collect::<Vec<_>>()
        .join(", ");
    let unlisted = missing.len().saturating_sub(GLYPH_REFUSAL_NAMES);
    let more = if unlisted > 0 {
        format!(" and {unlisted} more")
    } else {
        String::new()
    };
    Err(PdfError::unsupported(format!(
        "{MISSING_GLYPH_REFUSAL} for {named}{more} in {what}. Nothing was written: PDFium \
         would draw those characters as .notdef (nothing, or an empty box). Remove or replace \
         them; a line break needs a separate text op."
    )))
}

/// Render width used for the ink check. Wide enough that a 9pt value in a
/// Letter-width field covers several pixels; small enough to stay cheap.
const VERIFY_RENDER_WIDTH_PX: i32 = 1224;

/// A write caller picks no render width: every edit is verified at
/// [`VERIFY_RENDER_WIDTH_PX`], so a page too tall for the budget at that
/// width cannot be verified, and an unverified edit is not published.
pub(super) const VERIFY_RENDER_REMEDY: &str = "GlassPDF verifies every edit with a render at \
     this fixed width, so it cannot verify an edit on a page this tall. Nothing was written.";

// ---------------------------------------------------------------------------
// Shared
// ---------------------------------------------------------------------------

/// Save a mutated scratch document and reopen it as an owned handle, so
/// every verification below runs against the bytes a viewer would get. The
/// output carries `hooks`, the source's, so its reopen walk and every read
/// after it honour the same cancellation, and the source's `password`: a
/// save keeps an encrypted source's `/Encrypt`, so the output needs it too.
fn save_as_document(
    document: &PdfiumDocument<'_>,
    hooks: &std::sync::Arc<dyn PdfHooks>,
    password: Option<&std::sync::Arc<crate::PdfPassword>>,
) -> Result<PdfDocument, PdfError> {
    let bytes = document
        .save_to_bytes()
        .map_err(|error| PdfError::backend(format!("Could not save the PDF: {error}")))?;
    // These bytes are GlassPDF's own output, so a reopen refusal is a
    // failure of the write, never `Malformed` input from the caller.
    PdfDocument::open_bytes(bytes, password.cloned(), hooks.clone()).map_err(|error| {
        match error.kind {
            PdfErrorKind::BackendUnavailable | PdfErrorKind::Cancelled => error,
            _ => PdfError::backend(format!("The saved output did not reopen: {error}")),
        }
    })
}

/// Refuse a text the core would draw that is longer than
/// `limits.max_drawn_text_chars`, before anything is written.
fn refuse_long_drawn_text(what: &str, text: &str) -> Result<(), PdfError> {
    let limit = PdfLimits::CURRENT.max_drawn_text_chars;
    let chars = text.chars().count();
    if chars > limit {
        return Err(PdfError::new(
            PdfErrorKind::LimitExceeded,
            format!(
                "{what} has {chars} characters; the limit (limits.max_drawn_text_chars) is \
                 {limit}. Nothing was written. Split it into several texts."
            ),
        ));
    }
    Ok(())
}

fn page_index(page_number: u32, page_count: PdfPageIndex) -> Result<PdfPageIndex, PdfError> {
    if page_number == 0 || page_number as i64 > page_count as i64 {
        return Err(PdfError::invalid(format!(
            "page {page_number} is out of range; the PDF has {page_count} page(s)"
        )));
    }
    Ok((page_number - 1) as PdfPageIndex)
}

fn page_text(document: &PdfiumDocument<'_>, index: PdfPageIndex) -> Result<String, PdfError> {
    let page = pdfium::page_at(document, index as usize + 1)?;
    page.text()
        .map(|text| pdfium::all_text(&text))
        .map_err(|error| {
            PdfError::backend(format!(
                "Could not read text on page {}: {error}",
                index + 1
            ))
        })
}

pub(crate) fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::annotations::tests::free_text;
    use super::*;
    use crate::test_support::files::{overlay, rotate, text_census};
    // The shared helpers, at their pre-move paths for the sibling tests.
    pub(crate) use crate::testing::{assemble_pdf, pdfium_or_skip, refusal_or_skip, stream};
    use std::path::{Path, PathBuf};

    pub(super) fn flat_fixture(dir: &Path) -> PathBuf {
        let path = dir.join("flat.pdf");
        std::fs::write(
            &path,
            crate::test_support::text_pdf("Flat form", "Account Number:\nAgree:"),
        )
        .unwrap();
        path
    }

    /// A hand-built one-page AcroForm with a text field named `name` and a
    /// checkbox named `agree`, both with the appearance dictionaries PDFium
    /// needs to toggle them. Written by hand so the test owns every byte and
    /// depends on no external tool.
    pub(in super::super) fn acroform_fixture(dir: &Path, need_appearances: bool) -> PathBuf {
        let objects: Vec<String> =
            vec![
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [6 0 R 7 0 R 11 0 R] \
             /Contents 4 0 R /Resources << /Font << /Helv 8 0 R >> >> >>"
                .to_string(),
            stream("BT /Helv 12 Tf 72 700 Td (Name:) Tj 0 -55 Td (Agree:) Tj ET"),
            format!(
                "<< /Fields [6 0 R 7 0 R 11 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 8 0 R >> >> \
                 /NeedAppearances {need_appearances} >>"
            ),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [150 690 400 715] /F 4 \
             /DA (/Helv 10 Tf 0 g) /P 3 0 R /MK << /BC [0 0 0] >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /Rect [130 640 150 660] /F 4 \
             /V /Off /AS /Off /P 3 0 R /MK << /BC [0 0 0] >> \
             /AP << /N << /Yes 9 0 R /Off 10 0 R >> >> >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            stream_with("<< /Type /XObject /Subtype /Form /BBox [0 0 20 20]", "0 g 3 3 14 14 re f"),
            stream_with("<< /Type /XObject /Subtype /Form /BBox [0 0 20 20]", ""),
            // A combo box (Ch with the Combo flag, bit 18), no /AP: filled
            // by choice.
            "<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (kind) /Opt [(Long) (Short)] \
             /V (Long) /Rect [150 600 300 620] /F 4 /DA (/Helv 10 Tf 0 g) /P 3 0 R >>"
                .to_string(),
        ];
        let path = dir.join("acroform.pdf");
        std::fs::write(&path, assemble_pdf(&objects)).unwrap();
        path
    }

    /// Two pages sharing one text field: a `/Tx` parent `Name` (`/V (Ada
    /// Lovelace)`, NeedAppearances on) with a widget on each page, the
    /// shape of a name repeated in every page's header.
    pub(super) fn two_page_text_field() -> Vec<u8> {
        let page = |annot: u32| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [{annot} 0 R] \
                 /Contents 8 0 R /Resources << /Font << /Helv 7 0 R >> >> >>"
            )
        };
        let widget = |page: u32| {
            format!(
                "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [100 300 280 330] \
                 /P {page} 0 R /F 4 /MK << /BC [0 0 0] >> >>"
            )
        };
        assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /NeedAppearances true \
             /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 2 >>".to_string(),
            page(5),
            "<< /FT /Tx /T (Name) /V (Ada Lovelace) /DA (/Helv 12 Tf 0 g) /Kids [5 0 R 6 0 R] >>"
                .to_string(),
            widget(3),
            widget(9),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            stream("BT /Helv 12 Tf 30 310 Td (Name:) Tj ET"),
            page(6),
        ])
    }

    pub(super) fn stream_with(dict_open: &str, content: &str) -> String {
        format!(
            "{dict_open} /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    }

    /// Decision 12, no silent drop: a character the embedded Inter face has
    /// no glyph for is refused by name before anything is written, never
    /// placed as `.notdef`. Accented Latin, which Inter covers, still lands.
    #[test]
    fn overlay_and_free_text_refuse_characters_the_embedded_face_cannot_draw() {
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let output = dir.path().join("never.pdf");
        let text = |text: &str| {
            vec![OverlayOp::Text(OverlayText {
                page: 1,
                x: 300.0,
                y: 500.0,
                text: text.to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            })]
        };
        let Some(error) = refusal_or_skip(
            overlay(
                &source,
                &output,
                &text("Total \u{5408}\u{8A08} \u{1F600} \u{5408} ok"),
            ),
            "overlay",
        ) else {
            return;
        };
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.starts_with(MISSING_GLYPH_REFUSAL), "{error}");
        for named in ["'\u{5408}' (U+5408)", "'\u{8A08}' (U+8A08)", "(U+1F600)"] {
            assert!(
                error.message.contains(named),
                "{named} missing from: {error}"
            );
        }
        assert_eq!(
            error.message.matches("U+5408").count(),
            1,
            "named once: {error}"
        );
        assert!(
            !error.message.contains("'T'"),
            "covered characters are not named: {error}"
        );
        assert!(error.message.contains("overlay text on page 1"), "{error}");
        assert!(!output.exists(), "a refused overlay writes nothing");

        let error = overlay(&source, &output, &text("line one\nline two")).unwrap_err();
        assert!(
            error.message.contains("U+000A"),
            "a line break is not drawn: {error}"
        );
        assert!(!output.exists());

        let written =
            overlay(&source, &output, &text("Caf\u{E9} Z\u{FC}rich \u{2014} ok")).unwrap();
        assert!(
            written.report.texts_missing.is_empty(),
            "{:?}",
            written.report
        );

        let document = PdfDocument::open(std::fs::read(&source).unwrap()).unwrap();
        let error = document
            .annotate(&[free_text([300.0, 400.0, 500.0, 440.0], "Note \u{5408}")])
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.starts_with(MISSING_GLYPH_REFUSAL), "{error}");
        assert!(error.message.contains("free_text on page 1"), "{error}");
    }

    /// A reopen of GlassPDF's own saved output that fails is the write's
    /// failure (`Backend`), never the caller's `Malformed` input. The
    /// scratch opens lazily, so its unloadable second page reaches the save.
    #[test]
    fn a_saved_output_that_does_not_reopen_is_a_backend_failure() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R >>".into(),
            "(not a page)".into(),
            stream("BT ET"),
        ]);
        let _guard = backend::operation_guard();
        let Some(scratch) = pdfium_or_skip(backend::open_bytes(bytes, None), "saved-output reopen")
        else {
            return;
        };
        let error = save_as_document(
            &scratch,
            &(std::sync::Arc::new(crate::SystemHooks) as _),
            None,
        )
        .map(drop)
        .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Backend, "{error}");
        assert!(
            error.message.starts_with("The saved output did not reopen"),
            "{error}"
        );
    }

    /// Truncated and garbage bytes are refused as malformed by both
    /// constructors, before any read or write can run: never a panic, never
    /// a partial document. (A host's missing file, its `Io` read and the
    /// output it must not leave behind are the host adapter's; GlassWork
    /// tests them in `glass_pdf::paths`.)
    #[test]
    fn malformed_inputs_fail_cleanly_and_write_nothing() {
        let good = crate::test_support::text_pdf("Flat form", "Account Number:\nAgree:");
        let truncated = good[..good.len() / 2].to_vec();
        let garbage = b"%PDF-1.4\nthis is not a pdf\n".to_vec();
        for (name, bytes) in [("truncated", truncated), ("garbage", garbage)] {
            let error = match PdfDocument::open(bytes.clone()) {
                Err(error) => error,
                Ok(_) => panic!("{name} bytes opened"),
            };
            if error.is_backend_unavailable() {
                eprintln!("Skipping malformed-input assertion: {error}");
                return;
            }
            assert_eq!(error.kind, PdfErrorKind::Malformed, "{name}: {error}");
            let error = PdfDocument::open_reader(std::io::Cursor::new(bytes))
                .map(drop)
                .unwrap_err();
            assert_eq!(
                error.kind,
                PdfErrorKind::Malformed,
                "{name} reader: {error}"
            );
        }
    }

    /// The write path's growth over a 4x longer document, judged the way the
    /// reader's is (`tests::assert_growth_within` in lib.rs). Each operation
    /// saves or reads every page, so each may grow linearly but not faster:
    /// walking from the first page again for every page grows ~16x and
    /// fails. Overlay stamps one page, but its save and source check are
    /// linear (1.9x to 2.7x over this step here), so a constant bound would
    /// fail, and a linear pass added to it, such as re-rendering every page
    /// to verify, is beyond what a ratio can see.
    #[test]
    fn write_path_grows_with_the_pages_it_touches() {
        use super::super::tests::{
            assert_growth_within, text_pdf_of_pages, GROWTH_BASE_PAGES, GROWTH_STEP,
            LINEAR_GROWTH_BOUND,
        };
        let dir = tempfile::tempdir().unwrap();
        let small_pages = GROWTH_BASE_PAGES;
        let large_pages = GROWTH_BASE_PAGES * GROWTH_STEP as usize;
        let small = text_pdf_of_pages(dir.path(), small_pages);
        // The first read also loads PDFium, so it stays out of the timings.
        if pdfium_or_skip(text_census(&small), "write-path growth").is_none() {
            return;
        }
        let large = text_pdf_of_pages(dir.path(), large_pages);

        let timed_census = |source: &Path, pages: usize| {
            let started = std::time::Instant::now();
            let census = text_census(source).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(census.pages as usize, pages);
            elapsed
        };
        assert_growth_within(
            "text census",
            LINEAR_GROWTH_BOUND,
            || timed_census(&small, small_pages),
            || timed_census(&large, large_pages),
        );

        let output = dir.path().join("growth-output.pdf");
        let timed_overlay = |source: &Path, pages: usize| {
            let ops = vec![OverlayOp::Text(OverlayText {
                page: pages as u32,
                x: 72.0,
                y: 40.0,
                text: "Stamped on the last page".to_string(),
                size: 9.0,
                align: OverlayAlign::Left,
            })];
            let started = std::time::Instant::now();
            let report = overlay(source, &output, &ops).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(report.report.texts_extracted, 1, "{report:?}");
            elapsed
        };
        assert_growth_within(
            "overlay and verify one page",
            LINEAR_GROWTH_BOUND,
            || timed_overlay(&small, small_pages),
            || timed_overlay(&large, large_pages),
        );

        let timed_rotate = |source: &Path, pages: usize| {
            let started = std::time::Instant::now();
            let rotated = rotate(source, &output, 90).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(rotated.report.page_count as usize, pages);
            elapsed
        };
        assert_growth_within(
            "rotate every page",
            LINEAR_GROWTH_BOUND,
            || timed_rotate(&small, small_pages),
            || timed_rotate(&large, large_pages),
        );
    }

    #[test]
    fn handle_writes_leave_the_source_handle_untouched_and_stamp_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), true);
        let bytes = std::fs::read(&source).unwrap();
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes.clone()), "open") else {
            return;
        };
        let source_revision = document.revision().unwrap().clone();

        let ops = vec![OverlayOp::Text(OverlayText {
            page: 1,
            x: 72.0,
            y: 600.0,
            text: "stamped".to_string(),
            size: 10.0,
            align: OverlayAlign::Left,
        })];
        let (stamped, report) = document.overlay(&ops).unwrap();
        assert_eq!(report.source_revision, source_revision);
        assert_eq!(report.output_revision, *stamped.revision().unwrap());
        assert_ne!(report.output_revision, source_revision);
        assert_eq!(report.texts_extracted, 1);
        // The source handle still holds the exact bytes it was opened from,
        // and still reads as the unstamped document.
        assert_eq!(document.bytes().unwrap(), bytes.as_slice());
        assert_eq!(document.revision().unwrap(), &source_revision);
        assert!(document.search("stamped", 5).unwrap().is_empty());
        assert_eq!(stamped.search("stamped", 5).unwrap().len(), 1);

        let mut values = BTreeMap::new();
        values.insert("name".to_string(), FieldValue::Text("Handle".to_string()));
        values.insert("agree".to_string(), FieldValue::Checked(true));
        // Chain a write onto a written document: revisions keep moving.
        let (filled, fill) = stamped.fill_form(&values).unwrap();
        assert_eq!(fill.source_revision, *stamped.revision().unwrap());
        assert_eq!(fill.output_revision, *filled.revision().unwrap());
        assert_eq!(fill.filled.len(), 2, "{fill:?}");
        assert!(
            fill.filled
                .iter()
                .all(|field| field.visible_in_render == Some(true)),
            "{fill:?}"
        );
        assert_eq!(
            filled.search("stamped", 5).unwrap().len(),
            1,
            "earlier write survives"
        );

        let (rotated, rotate) = filled.rotate(90, None).unwrap();
        assert_eq!(rotate.page_count, 1);
        assert_ne!(rotated.revision(), filled.revision());

        let (parts, _) = rotated.split().unwrap();
        assert_eq!(parts.len(), 1);
        let (merged, _) = PdfDocument::merge(&[&parts[0], &document]).unwrap();
        assert_eq!(merged.page_count(), 2);
        assert_eq!(merged.text_census().unwrap().pages, 2);
        assert_eq!(document.form_fields().unwrap().len(), 3);
    }

    fn text_at(y: f32, text: &str, size: f32) -> OverlayOp {
        OverlayOp::Text(OverlayText {
            page: 1,
            x: 72.0,
            y,
            text: text.to_string(),
            size,
            align: OverlayAlign::Left,
        })
    }

    /// Every refusal limit in `PdfLimits` is enforced by kind, names its
    /// field, and writes nothing; the limit itself is accepted.
    #[test]
    fn drawn_text_and_transaction_edits_over_their_limits_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let source = std::fs::read(flat_fixture(dir.path())).unwrap();
        let Some(document) = pdfium_or_skip(PdfDocument::open(source), "open") else {
            return;
        };
        let limits = PdfLimits::CURRENT;
        let over = "a".repeat(limits.max_drawn_text_chars + 1);
        let refused = [
            document.overlay(&[text_at(500.0, &over, 1.0)]).map(drop),
            document
                .annotate(&[free_text([300.0, 400.0, 500.0, 440.0], &over)])
                .map(drop),
        ];
        for error in refused {
            let error = error.unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
            assert!(
                error.message.contains("limits.max_drawn_text_chars"),
                "{error}"
            );
        }
        let at_limit = "a".repeat(limits.max_drawn_text_chars);
        document
            .overlay(&[text_at(500.0, &at_limit, 1.0)])
            .expect("a text of exactly the limit is drawn");

        let edits = vec![
            crate::PdfOperation::Rotate {
                degrees: 90,
                pages: None
            };
            limits.max_transaction_edits + 1
        ];
        let error = document
            .apply(&crate::PdfTransaction {
                base_revision: None,
                actor: None,
                edits,
            })
            .map(drop)
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(
            error.message.contains("limits.max_transaction_edits"),
            "{error}"
        );
    }

    /// Characters Inter draws land and are measured in the render; right-
    /// to-left scripts it has no glyphs for are refused by code point, in
    /// an overlay and a `free_text` alike, before anything is written.
    #[test]
    fn overlay_measures_each_latin_text_in_the_render_and_refuses_hebrew_and_arabic() {
        let dir = tempfile::tempdir().unwrap();
        let source = std::fs::read(flat_fixture(dir.path())).unwrap();
        let Some(document) = pdfium_or_skip(PdfDocument::open(source), "open") else {
            return;
        };
        let accepted = [
            "Caf\u{E9} Z\u{FC}rich \u{C5}ngstr\u{F6}m",
            "\u{201C}quoted\u{201D} \u{2018}single\u{2019}",
            "en \u{2013} em \u{2014} dash",
            "\u{20AC} 1.234,56",
        ];
        let ops = accepted
            .iter()
            .enumerate()
            .map(|(index, text)| text_at(300.0 - 30.0 * index as f32, text, 12.0))
            .collect::<Vec<_>>();
        let (_, report) = document.overlay(&ops).unwrap();
        // Measured 2026-09-29, and reported rather than hidden: Inter draws
        // U+2019 and U+201D with the glyphs it maps U+02BC and U+02EE to, and
        // the ToUnicode PDFium writes for the subset names the lower code
        // point, so the text layer (and a copy-paste) reads `ʼ` and `ˮ`.
        // The string is drawn and visible, but its extraction check fails.
        assert_eq!(
            report.texts_missing,
            vec![accepted[1].to_string()],
            "{report:?}"
        );
        assert_eq!(report.placements.len(), accepted.len());
        for placement in &report.placements {
            assert_eq!(
                placement.visible_in_render,
                Some(true),
                "{:?} did not show in the render",
                placement.text
            );
        }

        for (text, code_points) in [
            (
                "\u{5E9}\u{5DC}\u{5D5}\u{5DD}",
                ["U+05E9", "U+05DC", "U+05D5", "U+05DD"],
            ),
            (
                "\u{645}\u{631}\u{62D}\u{628}",
                ["U+0645", "U+0631", "U+062D", "U+0628"],
            ),
        ] {
            for error in [
                document.overlay(&[text_at(300.0, text, 12.0)]).map(drop),
                document
                    .annotate(&[free_text([300.0, 400.0, 500.0, 440.0], text)])
                    .map(drop),
            ] {
                let error = error.unwrap_err();
                assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
                for code_point in code_points {
                    assert!(error.message.contains(code_point), "{code_point}: {error}");
                }
            }
        }
    }

    /// Text that lands where it cannot be seen fails verification: black
    /// text over a black box the previous edit drew leaves the pixels as
    /// they were, so the placement is not visible and the receipt does not
    /// pass.
    #[test]
    fn overlay_text_drawn_invisibly_fails_the_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let source = std::fs::read(flat_fixture(dir.path())).unwrap();
        let Some(document) = pdfium_or_skip(PdfDocument::open(source), "open") else {
            return;
        };
        let black_box = OverlayOp::Rect(OverlayRect {
            page: 1,
            rect: [60.0, 280.0, 400.0, 330.0],
            stroke_width: 0.0,
            fill: true,
            color: [0, 0, 0],
        });
        let (_, receipt) = document
            .apply(&crate::PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![
                    crate::PdfOperation::Overlay {
                        operations: vec![black_box],
                    },
                    crate::PdfOperation::Overlay {
                        operations: vec![text_at(300.0, "Hidden", 12.0)],
                    },
                ],
            })
            .unwrap();
        let crate::PdfOperationOutcome::Overlay(report) = &receipt.steps[1] else {
            panic!("the second step is an overlay");
        };
        assert_eq!(report.placements[0].visible_in_render, Some(false));
        assert_eq!(
            receipt.verification.overlay_texts_not_visible,
            vec!["Hidden".to_string()]
        );
        assert!(!receipt.verification.passed, "{:?}", receipt.verification);
    }

    fn filled_rect(rect: [f32; 4], color: [u8; 3]) -> OverlayOp {
        OverlayOp::Rect(OverlayRect {
            page: 1,
            rect,
            stroke_width: 0.0,
            fill: true,
            color,
        })
    }

    /// A box drawn in the SAME overlay call as a text counts, before the
    /// text or after it: each text is measured against a render of the call
    /// without it, not against the source. Black text on a black box drawn
    /// first, and text a white rect then covers (over source text, so the
    /// source crop differs), are not visible and fail the receipt; the
    /// white-out-and-rewrite a form correction uses is visible and passes.
    #[test]
    fn overlay_text_under_or_over_a_box_in_the_same_call_is_measured_against_that_box() {
        let dir = tempfile::tempdir().unwrap();
        let source = std::fs::read(flat_fixture(dir.path())).unwrap();
        let Some(document) = pdfium_or_skip(PdfDocument::open(source), "open") else {
            return;
        };
        let label = document
            .page_content(1)
            .unwrap()
            .text_spans
            .into_iter()
            .find(|span| span.text.contains("Account Number"))
            .map(|span| span.bbox)
            .expect("the fixture's label");
        let cover = [
            label[0] - 4.0,
            label[1] - 4.0,
            label[2] + 60.0,
            label[3] + 4.0,
        ];
        let on_label = |text: &str| {
            OverlayOp::Text(OverlayText {
                page: 1,
                x: label[0],
                y: label[1] + 1.0,
                text: text.to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            })
        };
        let cases = [
            (
                "black box, then text",
                vec![
                    filled_rect([60.0, 280.0, 400.0, 330.0], [0, 0, 0]),
                    text_at(300.0, "Hidden", 12.0),
                ],
                false,
            ),
            (
                "text over source text, then a white rect",
                vec![on_label("Covered"), filled_rect(cover, [255, 255, 255])],
                false,
            ),
            (
                "white rect over source text, then text",
                vec![filled_rect(cover, [255, 255, 255]), on_label("Rewritten")],
                true,
            ),
            (
                "white rect on a blank area, then text",
                vec![
                    filled_rect([60.0, 280.0, 400.0, 330.0], [255, 255, 255]),
                    text_at(300.0, "Blank", 12.0),
                ],
                true,
            ),
        ];
        for (what, operations, visible) in cases {
            let (_, receipt) = document
                .apply(&crate::PdfTransaction {
                    base_revision: None,
                    actor: None,
                    edits: vec![crate::PdfOperation::Overlay { operations }],
                })
                .unwrap();
            let crate::PdfOperationOutcome::Overlay(report) = &receipt.steps[0] else {
                panic!("{what}: the step is an overlay");
            };
            assert_eq!(
                report.placements[0].visible_in_render,
                Some(visible),
                "{what}: {report:?}"
            );
            assert!(report.texts_missing.is_empty(), "{what}: {report:?}");
            let verification = &receipt.verification;
            let not_visible = if visible {
                Vec::new()
            } else {
                vec![report.placements[0].text.clone()]
            };
            assert_eq!(
                verification.overlay_texts_not_visible, not_visible,
                "{what}: {verification:?}"
            );
            assert!(
                verification.overlay_texts_unverified.is_empty(),
                "{what}: {verification:?}"
            );
            // Text written where the source had text is also a collision,
            // which fails the receipt on its own; away from it, a visible
            // text passes.
            let collides = report.collision_count > 0;
            assert_eq!(
                verification.passed,
                visible && !collides,
                "{what}: {verification:?}"
            );
        }
    }

    /// Verification crops map points through the page's display matrix:
    /// on a page with `/Rotate` 90, 180 or 270 an overlay text, a filled
    /// square annotation and a filled form field are each measured where
    /// they render, and each is visible.
    #[test]
    fn overlay_annotation_and_fill_are_measured_where_they_render_on_rotated_pages() {
        let dir = tempfile::tempdir().unwrap();
        let flat = std::fs::read(flat_fixture(dir.path())).unwrap();
        let form = std::fs::read(acroform_fixture(dir.path(), true)).unwrap();
        let Some(flat) = pdfium_or_skip(PdfDocument::open(flat), "open") else {
            return;
        };
        let form = PdfDocument::open(form).unwrap();
        let square = AnnotationOp::Square(SquareOp {
            page: 1,
            rect: [300.0, 150.0, 380.0, 200.0],
            color: [0, 90, 220],
            fill: true,
            stroke_width: 1.0,
            opacity: 1.0,
            contents: None,
            author: "Tester".to_string(),
        });
        let values = std::iter::once(("name".to_string(), FieldValue::Text("Turned".to_string())))
            .collect::<BTreeMap<_, _>>();
        for degrees in [90, 180, 270] {
            let (turned, _) = flat.rotate(degrees, None).unwrap();
            assert_eq!(
                turned.pages().unwrap()[0].intrinsic_rotation_degrees,
                degrees as f32
            );
            let (_, overlay) = turned.overlay(&[text_at(100.0, "Turned", 12.0)]).unwrap();
            assert!(overlay.texts_missing.is_empty(), "{degrees}: {overlay:?}");
            assert_eq!(
                overlay.placements[0].visible_in_render,
                Some(true),
                "{degrees}: {overlay:?}"
            );
            let (_, annotated) = turned.annotate(std::slice::from_ref(&square)).unwrap();
            assert!(
                matches!(
                    annotated.annotations[0].visible_in_render,
                    AnnotationVisibility::Visible
                ),
                "{degrees}: {annotated:?}"
            );
            let (turned_form, _) = form.rotate(degrees, None).unwrap();
            let (_, filled) = turned_form.fill_form(&values).unwrap();
            assert_eq!(
                filled.filled[0].visible_in_render,
                Some(true),
                "{degrees}: {filled:?}"
            );
        }
    }
}

/// Real-file end-to-end drivers. Opt in with a path to a flat form PDF:
///
/// ```text
/// GLASSWORK_E2E_FORM="/path/to/form.pdf" cargo test --lib e2e_real_form -- --ignored --nocapture
/// ```
///
/// Writes the overlaid PDF and a PNG of page 1 beside it so a human can look.
#[cfg(test)]
mod e2e {
    use super::*;
    use crate::test_support::files::{overlay, page_content, render_page};
    use std::path::PathBuf;

    #[test]
    #[ignore = "needs GLASSWORK_E2E_FORM pointing at a real flat form"]
    fn e2e_real_form_overlay_renders_for_inspection() {
        let Ok(form) = std::env::var("GLASSWORK_E2E_FORM") else {
            eprintln!("GLASSWORK_E2E_FORM not set");
            return;
        };
        let out_dir = std::env::var("GLASSWORK_E2E_OUT")
            .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
        let source = PathBuf::from(&form);
        let output = PathBuf::from(&out_dir).join("e2e-overlay.pdf");
        // Read the geometry first, the way an agent would through inspect.
        let content = page_content(&form, 1).unwrap();
        let find = |needle: &str| {
            content
                .text_spans
                .iter()
                .find(|span| span.text.contains(needle))
                .map(|span| span.bbox)
                .unwrap_or_else(|| {
                    panic!(
                        "no span {needle:?}; spans: {:?}",
                        content
                            .text_spans
                            .iter()
                            .map(|s| &s.text)
                            .take(60)
                            .collect::<Vec<_>>()
                    )
                })
        };
        let account = find("Account Number");
        let dated = find("Dated");
        eprintln!("Account Number bbox = {account:?}; Dated bbox = {dated:?}");
        let ops = vec![
            OverlayOp::Text(OverlayText {
                page: 1,
                x: account[2] + 6.0,
                y: account[1] + 2.0,
                text: "U22414480".to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            }),
            OverlayOp::Text(OverlayText {
                page: 1,
                x: dated[2] + 6.0,
                y: dated[1] + 2.0,
                text: "09/06/2026".to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            }),
        ];
        let report = overlay(&source, &output, &ops).unwrap();
        eprintln!("{report:#?}");
        assert!(report.report.texts_missing.is_empty());
        let png = render_page(&output.to_string_lossy(), 1, 1300).unwrap();
        let png_path = PathBuf::from(&out_dir).join("e2e-overlay.png");
        std::fs::write(&png_path, png).unwrap();
        eprintln!("wrote {} and {}", output.display(), png_path.display());
    }
}
