//! What an edit kept.
//!
//! Every write saves with `FPDF_SaveAsCopy`, which rewrites the whole file,
//! so no output is byte-identical to its source, not even on a page no edit
//! touched. What can be promised, and is checked on every transaction, is
//! semantic: the pages no edit touched keep their text, links, annotations
//! and image count, and the fields no fill named keep their values. The
//! same page facts, with page geometry, are what `verify_transaction`
//! compares between a replay and a supplied output.

use std::collections::{BTreeMap, BTreeSet};

use pdfium_render::prelude::{
    PdfDocument as PdfiumDocument, PdfPageObject, PdfPageObjectType, PdfPageObjectsCommon,
};
use serde::Serialize;

use super::hooks::check_cancelled;
use super::write::{normalize, AnnotationInfo, AnnotationKind, ANNOTATION_ID_PREFIX};
use super::{backend, pdfium, PdfDocument, PdfError, PdfLinkTarget};

/// Why [`PdfPreservationReport::byte_identical`] is always false.
const BYTE_IDENTITY_REASON: &str = "FPDF_SaveAsCopy rewrites the whole file: object numbers, \
     offsets and stream encodings change on every page, touched or not. Untouched pages are \
     preserved semantically (text, links, annotations, image count), never byte for byte.";

/// What the output of a transaction kept of the pages no edit touched and
/// the fields no fill named. Every `*_changed` list is empty for a correct
/// edit; a non-empty one fails the receipt's verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfPreservationReport {
    /// Always false; `byte_identity_reason` says why.
    pub byte_identical: bool,
    pub byte_identity_reason: &'static str,
    /// The source's pages no edit touched, in source page numbers: the
    /// pages every `*_changed_pages` list was checked on. Empty when an
    /// edit (a rotation) touches every page.
    pub untouched_pages: Vec<u32>,
    /// Untouched pages whose extracted text, whitespace-normalized,
    /// differs in the output.
    pub text_changed_pages: Vec<u32>,
    /// Untouched pages whose link boxes (to 0.5 pt) or targets differ. An
    /// internal link's target is compared where its page moved to; a link
    /// to a deleted page must no longer resolve.
    pub links_changed_pages: Vec<u32>,
    /// Untouched pages whose annotations differ in kind, subtype, rect or
    /// quads (to 0.5 pt), contents, author, flags or `/NM`. Not compared:
    /// dates, the `/NM` GlassPDF mints (`glasswork-…`), and appearance
    /// streams, which rendering a page generates in memory.
    pub annotations_changed_pages: Vec<u32>,
    /// Untouched pages whose count of image objects (form XObjects
    /// included) differs.
    pub image_count_changed_pages: Vec<u32>,
    /// Untouched pages whose displayed size (to 0.5 pt) or rotation differs.
    pub geometry_changed_pages: Vec<u32>,
    /// Fields no fill in the transaction named whose values differ, by
    /// name. A field on a deleted page is not compared: it is gone.
    pub form_values_changed: Vec<String>,
    pub page_count_before: u32,
    pub page_count_after: u32,
}

impl PdfPreservationReport {
    /// A report that found nothing, for tests that fold one into a summary.
    #[cfg(test)]
    pub(crate) fn unchanged() -> Self {
        Self {
            byte_identical: false,
            byte_identity_reason: BYTE_IDENTITY_REASON,
            untouched_pages: Vec::new(),
            text_changed_pages: Vec::new(),
            links_changed_pages: Vec::new(),
            annotations_changed_pages: Vec::new(),
            image_count_changed_pages: Vec::new(),
            geometry_changed_pages: Vec::new(),
            form_values_changed: Vec::new(),
            page_count_before: 1,
            page_count_after: 1,
        }
    }

    /// Whether any untouched page or unnamed field changed.
    pub(crate) fn found_changes(&self) -> bool {
        !self.text_changed_pages.is_empty()
            || !self.links_changed_pages.is_empty()
            || !self.annotations_changed_pages.is_empty()
            || !self.image_count_changed_pages.is_empty()
            || !self.geometry_changed_pages.is_empty()
            || !self.form_values_changed.is_empty()
    }
}

/// Compare `untouched` pages (`(source page, output page)` pairs) and the
/// fields `named_fields` leaves out, between `source` and `output`.
/// `page_map[i]` is where source page `i + 1` is in `output` (`None` once
/// deleted): an internal link on an untouched page must target its page
/// there.
pub(crate) fn preservation_report(
    source: &PdfDocument,
    output: &PdfDocument,
    untouched: &[(u32, u32)],
    named_fields: &BTreeSet<String>,
    page_map: &[Option<u32>],
) -> Result<PdfPreservationReport, PdfError> {
    let _guard = backend::operation_guard();
    let mut report = PdfPreservationReport {
        byte_identical: false,
        byte_identity_reason: BYTE_IDENTITY_REASON,
        untouched_pages: untouched.iter().map(|(page, _)| *page).collect(),
        text_changed_pages: Vec::new(),
        links_changed_pages: Vec::new(),
        annotations_changed_pages: Vec::new(),
        image_count_changed_pages: Vec::new(),
        geometry_changed_pages: Vec::new(),
        form_values_changed: Vec::new(),
        page_count_before: source.page_count() as u32,
        page_count_after: output.page_count() as u32,
    };
    for &(before, after) in untouched {
        check_cancelled(source.hooks().as_ref())?;
        let was = page_snapshot(source.inner(), before)?;
        let is = page_snapshot(output.inner(), after)?;
        if was.text != is.text {
            report.text_changed_pages.push(before);
        }
        if moved_links(&was.links, page_map) != is.links {
            report.links_changed_pages.push(before);
        }
        if without_appearance(&was.annotations) != without_appearance(&is.annotations) {
            report.annotations_changed_pages.push(before);
        }
        if was.images != is.images {
            report.image_count_changed_pages.push(before);
        }
        if (was.size, was.rotation_degrees) != (is.size, is.rotation_degrees) {
            report.geometry_changed_pages.push(before);
        }
    }
    // A field's widgets in any page order (a reorder moves them), and only
    // those on pages the output kept: a deleted page's fields are gone.
    let values = |document: &PdfDocument,
                  kept: &dyn Fn(u32) -> bool|
     -> Result<BTreeMap<String, Vec<Option<String>>>, PdfError> {
        let mut values: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
        for field in document.form_fields()? {
            if !named_fields.contains(&field.name) && kept(field.page) {
                values.entry(field.name).or_default().push(field.value);
            }
        }
        values.values_mut().for_each(|widgets| widgets.sort());
        Ok(values)
    };
    let kept_by_map = |page: u32| {
        (page as usize)
            .checked_sub(1)
            .and_then(|index| page_map.get(index))
            .is_some_and(Option::is_some)
    };
    let (was, is) = (values(source, &kept_by_map)?, values(output, &|_| true)?);
    let names: BTreeSet<&String> = was.keys().chain(is.keys()).collect();
    report.form_values_changed = names
        .into_iter()
        .filter(|name| was.get(*name) != is.get(*name))
        .cloned()
        .collect();
    Ok(report)
}

/// `links` as they must read once their pages moved by `page_map`: an
/// internal target renumbered, a link to a deleted page gone, since PDFium
/// resolves no page for it (measured: the `/Link` annotation stays).
fn moved_links(
    links: &[([i64; 4], PdfLinkTarget)],
    page_map: &[Option<u32>],
) -> Vec<([i64; 4], PdfLinkTarget)> {
    links
        .iter()
        .filter_map(|(bbox, target)| match target {
            PdfLinkTarget::InternalPage { page_number } => page_map
                .get(page_number.checked_sub(1)?)
                .copied()
                .flatten()
                .map(|page| {
                    (
                        *bbox,
                        PdfLinkTarget::InternalPage {
                            page_number: page as usize,
                        },
                    )
                }),
            PdfLinkTarget::ExternalUrl { .. } => Some((*bbox, target.clone())),
        })
        .collect()
}

/// The page facts an edit must keep on a page it did not touch, and that a
/// supplied output must share with a replay on every page. Lengths are in
/// half points, so a rewrite's float formatting cannot move them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageSnapshot {
    pub(crate) size: [i64; 2],
    pub(crate) rotation_degrees: i64,
    /// Whitespace-normalized extracted text.
    pub(crate) text: String,
    pub(crate) links: Vec<([i64; 4], PdfLinkTarget)>,
    pub(crate) annotations: Vec<AnnotationSignature>,
    pub(crate) images: usize,
}

/// An annotation without what a replay cannot reproduce: its dates, and a
/// `/NM` GlassPDF minted (the host's id source picks it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AnnotationSignature {
    pub(crate) kind: AnnotationKind,
    pub(crate) subtype: String,
    pub(crate) rect: [i64; 4],
    pub(crate) quads: Vec<[i64; 8]>,
    pub(crate) contents: Option<String>,
    pub(crate) author: Option<String>,
    /// `None` for an id GlassPDF minted.
    pub(crate) id: Option<String>,
    pub(crate) printed: bool,
    pub(crate) hidden: bool,
    /// What the handle holds: the bytes' answer only on a page nothing
    /// rendered first (see `AnnotationInfo::has_appearance`).
    pub(crate) has_appearance: bool,
}

impl AnnotationSignature {
    pub(crate) fn of(info: &AnnotationInfo) -> Self {
        Self {
            kind: info.kind,
            subtype: info.subtype.clone(),
            rect: info.rect.map(half_points),
            quads: info
                .quads
                .iter()
                .map(|quad| quad.map(half_points))
                .collect(),
            contents: info.contents.clone(),
            author: info.author.clone(),
            id: info
                .id
                .clone()
                .filter(|id| !id.starts_with(ANNOTATION_ID_PREFIX)),
            printed: info.printed,
            hidden: info.hidden,
            has_appearance: info.has_appearance,
        }
    }
}

fn without_appearance(annotations: &[AnnotationSignature]) -> Vec<AnnotationSignature> {
    annotations
        .iter()
        .cloned()
        .map(|annotation| AnnotationSignature {
            has_appearance: false,
            ..annotation
        })
        .collect()
}

/// A length in PDF points, rounded to the nearest half point.
pub(crate) fn half_points(value: f32) -> i64 {
    (f64::from(value) * 2.0).round() as i64
}

/// Page `page_number`'s snapshot. Caller holds the PDFium guard.
pub(super) fn page_snapshot(
    document: &PdfiumDocument<'_>,
    page_number: u32,
) -> Result<PageSnapshot, PdfError> {
    let page = pdfium::page_at(document, page_number as usize)?;
    let text = page.text().map_err(|error| {
        PdfError::backend(format!(
            "Could not read the text of page {page_number}: {error}"
        ))
    })?;
    let mut images = 0;
    for object in page.objects().iter() {
        images += image_count(&object, 0);
    }
    Ok(PageSnapshot {
        size: [
            half_points(page.width().value),
            half_points(page.height().value),
        ],
        rotation_degrees: page
            .rotation()
            .map(|rotation| rotation.as_degrees() as i64)
            .unwrap_or(0),
        text: normalize(&pdfium::all_text(&text)),
        links: pdfium::page_links(&page)
            .into_iter()
            .map(|link| (link.bbox.map(half_points), link.target))
            .collect(),
        annotations: pdfium::collect_annotations_on_page(&page, page_number as usize)
            .iter()
            .map(AnnotationSignature::of)
            .collect(),
        images,
    })
}

/// Form XObjects nest; the count stops at this depth. A comparison counts
/// both sides the same way, so a hostile nesting cannot fake a change.
const MAX_FORM_DEPTH: usize = 32;

/// Image objects in `object`, the form XObjects it nests included.
fn image_count(object: &PdfPageObject<'_>, depth: usize) -> usize {
    if object.object_type() == PdfPageObjectType::Image {
        return 1;
    }
    match object.as_x_object_form_object() {
        Some(form) if depth < MAX_FORM_DEPTH => form
            .as_range()
            .filter_map(|index| form.get(index).ok())
            .map(|child| image_count(&child, depth + 1))
            .sum(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{pdfium_or_skip, representative_document, representative_edit};
    use crate::{
        AnnotationOp, FieldValue, LinkOp, PdfOperation, PdfOperationKind, PdfTransaction,
        PdfVerificationStatus,
    };

    fn open() -> Option<PdfDocument> {
        pdfium_or_skip(
            PdfDocument::open_with_hooks(
                representative_document(),
                crate::testing::representative_hooks(),
            ),
            "open",
        )
    }

    fn apply(document: &PdfDocument, edit: PdfOperation) -> (PdfDocument, crate::PdfEditReceipt) {
        document
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![edit],
            })
            .unwrap()
    }

    /// An overlay on page 1 of the two-page document lists page 2 as
    /// untouched, with its text, link, note and image kept, and never
    /// claims byte identity.
    #[test]
    fn an_overlay_on_page_one_keeps_page_two() {
        let Some(document) = open() else {
            return;
        };
        let (_, receipt) = apply(&document, representative_edit(PdfOperationKind::Overlay));
        let preservation = &receipt.preservation;
        assert_eq!(preservation.untouched_pages, vec![2]);
        assert!(!preservation.found_changes(), "{preservation:#?}");
        assert!(!preservation.byte_identical);
        assert!(preservation
            .byte_identity_reason
            .contains("FPDF_SaveAsCopy"));
        assert_eq!(
            (
                preservation.page_count_before,
                preservation.page_count_after
            ),
            (2, 2)
        );
        assert_eq!(receipt.verification.status, PdfVerificationStatus::Passed);
        // What was compared on page 2 is really there to compare.
        let _guard = backend::operation_guard();
        let page = page_snapshot(document.inner(), 2).unwrap();
        assert!(page.text.contains("Page two is never touched"), "{page:?}");
        assert_eq!(page.links.len(), 1, "{page:?}");
        assert_eq!(page.images, 1, "{page:?}");
        assert!(
            page.annotations
                .iter()
                .any(|note| note.id.as_deref() == Some("existing-note")),
            "{page:?}"
        );
    }

    /// Every op declares exactly its reach: each representative edit
    /// touches page 1 only, a rotation every page, the removal and update
    /// of page 2's note and the deletion of page 2 page 2 only, and a
    /// reorder or a blank page's insertion no page (both pages are compared
    /// where they moved). An op that declared every page would escape the
    /// preservation check; it fails here by name.
    #[test]
    fn each_representative_edit_leaves_untouched_exactly_the_pages_it_does_not_reach() {
        let Some(document) = open() else {
            return;
        };
        for (kind, edit) in crate::testing::representative_edits() {
            // Redaction refuses form fields: its representative has none.
            let redactable;
            let document = if kind == PdfOperationKind::Redact {
                redactable = PdfDocument::open_with_hooks(
                    crate::testing::representative_document_for(kind),
                    crate::testing::representative_hooks(),
                )
                .unwrap();
                &redactable
            } else {
                &document
            };
            let (_, receipt) = apply(document, edit);
            let untouched: Vec<u32> = match kind {
                PdfOperationKind::Rotate => Vec::new(),
                PdfOperationKind::RemoveAnnotations
                | PdfOperationKind::UpdateAnnotations
                | PdfOperationKind::DeletePages => vec![1],
                PdfOperationKind::ReorderPages | PdfOperationKind::InsertBlankPages => {
                    vec![1, 2]
                }
                _ => vec![2],
            };
            assert_eq!(
                receipt.preservation.untouched_pages, untouched,
                "{kind:?} declares the wrong reach"
            );
            assert!(receipt.verification.passed, "{kind:?}: {receipt:#?}");
        }
    }

    /// Filling one field reports no other field changed; a rotation
    /// touches every page, so it leaves none to compare.
    #[test]
    fn a_fill_names_no_other_field_and_a_rotation_leaves_no_page_untouched() {
        let Some(document) = open() else {
            return;
        };
        let (output, receipt) = apply(&document, representative_edit(PdfOperationKind::FillForm));
        assert_eq!(receipt.preservation.untouched_pages, vec![2]);
        assert!(receipt.preservation.form_values_changed.is_empty());
        assert_eq!(receipt.verification.status, PdfVerificationStatus::Passed);
        let agree = |document: &PdfDocument| {
            document
                .form_fields()
                .unwrap()
                .into_iter()
                .find(|field| field.name == "agree")
                .unwrap()
                .value
        };
        assert_eq!(agree(&output), agree(&document));

        let (_, receipt) = apply(&document, representative_edit(PdfOperationKind::Rotate));
        assert!(receipt.preservation.untouched_pages.is_empty());
        assert!(!receipt.preservation.found_changes());
    }

    /// The detector itself: called with a page the edit DID change as if it
    /// were untouched, it names that page in each list the change reaches,
    /// and a field outside `named_fields` that changed by name. Folded into
    /// a summary, any of these fails it.
    #[test]
    fn a_change_to_a_page_or_field_declared_untouched_is_named() {
        let Some(document) = open() else {
            return;
        };
        let output_of = |edit: PdfOperation| apply(&document, edit).0;
        let stamped = output_of(PdfOperation::Overlay {
            operations: vec![crate::OverlayOp::Text(crate::OverlayText {
                page: 2,
                x: 300.0,
                y: 500.0,
                text: "Leaked".to_string(),
                size: 10.0,
                align: crate::OverlayAlign::Left,
            })],
        });
        let linked = output_of(PdfOperation::Annotate {
            annotations: vec![AnnotationOp::Link(LinkOp {
                page: 2,
                rect: [300.0, 400.0, 400.0, 420.0],
                url: Some("https://example.com/leak".to_string()),
                page_target: None,
            })],
        });
        let filled = output_of(PdfOperation::FillForm {
            fields: [("agree".to_string(), FieldValue::Checked(true))].into(),
        });
        let turned = output_of(PdfOperation::Rotate {
            degrees: 90,
            pages: Some(vec![2]),
        });
        let untouched = [(2, 2)];
        let named = BTreeSet::from(["name".to_string()]);
        let report = |output: &PdfDocument| {
            preservation_report(&document, output, &untouched, &named, &[Some(1), Some(2)]).unwrap()
        };
        let text = report(&stamped);
        assert_eq!(text.text_changed_pages, vec![2], "{text:#?}");
        assert!(text.links_changed_pages.is_empty() && text.annotations_changed_pages.is_empty());
        let link = report(&linked);
        assert_eq!(link.links_changed_pages, vec![2], "{link:#?}");
        assert_eq!(link.annotations_changed_pages, vec![2], "{link:#?}");
        assert!(link.text_changed_pages.is_empty());
        let field = report(&filled);
        assert_eq!(
            field.form_values_changed,
            vec!["agree".to_string()],
            "{field:#?}"
        );
        let geometry = report(&turned);
        assert_eq!(geometry.geometry_changed_pages, vec![2], "{geometry:#?}");
        // A turned page reads its lines in another order, so its text
        // compares as changed too; geometry names what moved.
        assert!(
            geometry.links_changed_pages.is_empty()
                && geometry.image_count_changed_pages.is_empty()
        );
        for found in [text, link, field, geometry] {
            assert!(found.found_changes());
            let summary = crate::transaction::summarize(&[], &found);
            assert_eq!(summary.status, PdfVerificationStatus::Failed);
            assert!(!summary.passed);
        }
    }

    /// Image objects are counted inside form XObjects too, and a page whose
    /// only image is wrapped in one reports it.
    #[test]
    fn images_nested_in_a_form_xobject_are_counted() {
        let form = crate::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /XObject << /Fm1 5 0 R >> >> >>"
                .to_string(),
            crate::testing::stream("q /Fm1 Do Q"),
            "<< /Type /XObject /Subtype /Form /BBox [0 0 200 200] \
             /Resources << /XObject << /Im1 6 0 R >> >> /Length 30 >>\nstream\nq 40 0 0 40 10 10 cm /Im1 Do Q\nendstream"
                .to_string(),
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length 7 >>\nstream\nFF0000>\nendstream"
                .to_string(),
        ]);
        let Some(document) = pdfium_or_skip(PdfDocument::open(form), "open") else {
            return;
        };
        let _guard = backend::operation_guard();
        assert_eq!(page_snapshot(document.inner(), 1).unwrap().images, 1);
    }
}
