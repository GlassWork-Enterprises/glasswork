use super::hooks::check_cancelled;
use super::write::{subtype_name, AnnotationInfo, AnnotationKind};
use super::{
    PdfAccessPermissions, PdfAnchor, PdfCapabilities, PdfFontCensus, PdfFontUsage, PdfLink,
    PdfLinkTarget, PdfLocatedSpan, PdfPageContent, PdfPageDescriptor, PdfResolvedAnchor,
    PdfSearchHit, PdfTextLayer, PdfTextSpan, MAX_RENDER_PIXELS, RENDER_BUDGET_REFUSAL,
};
use super::{PdfError, PdfErrorKind, PdfHooks, PdfProgress};
use pdfium_render::prelude::*;
use std::collections::BTreeSet;

/// PDF page numbers are 1-based everywhere in this module; PDFium's index is
/// not. This is the single place the two meet, and the one classification
/// of a page lookup: out of range is `InvalidRequest`, an in-range page
/// PDFium cannot load is `Malformed`. Every read of a caller's document
/// loads its pages here or through [`each_page`].
pub(super) fn page_at<'a>(
    document: &PdfDocument<'a>,
    page_number: usize,
) -> Result<PdfPage<'a>, PdfError> {
    let index = page_number
        .checked_sub(1)
        .ok_or_else(|| PdfError::invalid("Document page numbers are 1-based."))?;
    let count = usize::try_from(document.pages().len()).unwrap_or(0);
    if page_number > count {
        return Err(PdfError::invalid(format!(
            "Document has no page {page_number}; it has {count} page(s)."
        )));
    }
    let index = i32::try_from(index)
        .map_err(|_| PdfError::invalid(format!("Document has no page {page_number}.")))?;
    // In range but unloadable: the page itself is damaged.
    document.pages().get(index).map_err(|error| {
        PdfError::new(
            PdfErrorKind::Malformed,
            format!("Could not load PDF page {page_number}: {error}"),
        )
    })
}

/// Every page in order, loaded one at a time, each an error when PDFium
/// cannot load it. pdfium-render's `pages().iter()` instead ends at the
/// first such page without saying so, which read a 120-page file with a
/// damaged page 68 as a 67-page one. Walk pages with this, never `iter()`.
///
/// This is also where a walk meets the host's [`PdfHooks`]: before each
/// page it yields `Cancelled` (and nothing after) when the host asked to
/// stop, and after each page it reports [`PdfProgress::Page`] for the page
/// before. Progress trails by one page because the walk cannot see the
/// caller finish a page; the page after the last is never loaded, so the
/// last page is reported when the iterator is asked for the next.
pub(super) fn each_page<'a, 'd>(
    document: &'d PdfDocument<'a>,
    hooks: &'d dyn PdfHooks,
) -> impl Iterator<Item = Result<PdfPage<'a>, PdfError>> + 'd {
    each_page_up_to(document, hooks, usize::MAX)
}

/// [`each_page`] over the first `max_pages` pages only; progress names
/// that shorter walk's length, so its last page is reported too.
pub(super) fn each_page_up_to<'a, 'd>(
    document: &'d PdfDocument<'a>,
    hooks: &'d dyn PdfHooks,
    max_pages: usize,
) -> impl Iterator<Item = Result<PdfPage<'a>, PdfError>> + 'd {
    let count = usize::try_from(document.pages().len())
        .unwrap_or(0)
        .min(max_pages);
    let mut stopped = false;
    (1..=count + 1).map_while(move |page_number| {
        if stopped {
            return None;
        }
        if page_number > 1 {
            hooks.progress(PdfProgress::Page {
                page_number: page_number - 1,
                page_count: count,
            });
        }
        if page_number > count {
            return None;
        }
        if let Err(error) = check_cancelled(hooks) {
            stopped = true;
            return Some(Err(error));
        }
        Some(page_at(document, page_number))
    })
}

// ---------------------------------------------------------------------------
// Document-level bodies. Every read takes an already-open PDFium document,
// whichever `PdfDocument` constructor opened it, so both share one
// implementation and cannot drift.
// ---------------------------------------------------------------------------

/// What GlassPDF can do with this PDF, computed from it: a scan has no text
/// to select or search, a signed file cannot be rewritten, and `/P` narrows
/// which writes are allowed.
pub(super) fn capabilities(
    document: &PdfDocument<'_>,
    hooks: &dyn PdfHooks,
) -> Result<PdfCapabilities, PdfError> {
    let rewritable = !has_signature_values(document);
    let permissions = access_permissions(document);
    let granted = |grant: fn(&PdfAccessPermissions) -> bool| {
        rewritable && permissions.as_ref().is_some_and(grant)
    };
    let text_layer = has_text_layer(document, hooks)?;
    Ok(PdfCapabilities {
        renders_pages: true,
        text_selection: text_layer,
        search: text_layer,
        links: true,
        stable_citations: true,
        annotations: granted(|permissions| permissions.annotate),
        // What opens the reader's edit mode: notes, highlights and
        // comments (annotate) and the form panel (fill forms). Overlay text
        // there also needs modify_contents, which `permissions` answers;
        // each write still checks its own permission.
        edits: granted(|permissions| permissions.annotate || permissions.fill_forms),
    })
}

/// Whether any page carries a character PDFium extracts that is not
/// whitespace. Stops at the first one, so a text document costs one page;
/// an image-only scan loads every page's (empty) text layer, which is why
/// the walk honours cancellation. A UTF-16 surrogate half counts: it is half
/// of a real character. A page PDFium cannot load has no text to select and
/// does not end the search.
fn has_text_layer(document: &PdfDocument<'_>, hooks: &dyn PdfHooks) -> Result<bool, PdfError> {
    for page in each_page(document, hooks) {
        let page = match page {
            Ok(page) => page,
            Err(error) if error.kind == PdfErrorKind::Cancelled => return Err(error),
            Err(_) => continue,
        };
        let found = page.text().is_ok_and(|text| {
            text.chars().iter().any(|character| {
                let unit = character.unicode_value();
                char::from_u32(unit).map_or(unit != 0, |ch| ch != '\0' && !ch.is_whitespace())
            })
        });
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `/P` as PDFium reports it for the password the document was opened
/// with. `None` when pdfium-render cannot name the security handler
/// revision (it knows R2–R4, not the AES-256 R5/R6), so a caller treats the
/// permissions as unknown and refuses writes.
pub(super) fn access_permissions(document: &PdfDocument<'_>) -> Option<PdfAccessPermissions> {
    let permissions = document.permissions();
    let revision = permissions.security_handler_revision().ok()?;
    let annotate = permissions.can_add_or_modify_text_annotations().ok()?;
    Some(PdfAccessPermissions {
        encrypted: revision != PdfSecurityHandlerRevision::Unprotected,
        modify_contents: permissions.can_modify_document_content().ok()?,
        annotate,
        // The crate reads only bit 9 for R3+; bit 6 grants filling too.
        fill_forms: annotate
            || permissions
                .can_fill_existing_interactive_form_fields()
                .ok()?,
        assemble: permissions.can_assemble_document().ok()?,
        extract: permissions.can_extract_text_and_graphics().ok()?,
        print: permissions.can_print_high_quality().ok()?
            || permissions.can_print_only_low_quality().ok()?,
    })
}

/// Signature widgets can be empty. PDFium counts those too, and its signature
/// iterator stops at the first empty widget's absent /V dictionary. Check every
/// index and actual contents so a later signed field cannot be missed. This
/// detects retained signature values, not their cryptographic validity.
pub(super) fn has_signature_values(document: &PdfDocument<'_>) -> bool {
    let signatures = document.signatures();
    signatures.as_range().any(|index| {
        signatures
            .get(index)
            .ok()
            .is_some_and(|signature| !signature.bytes().is_empty())
    })
}

/// Loads every page. On a scan that load is the open's memory cost: PDFium
/// keeps what each page load read (a scan's image data) until the document
/// drops, ~1x the file. Sizes by index (`FPDF_GetPageSizeByIndexF`) load
/// nothing, but rotation still needs a load and `has_text_layer` loads every
/// page of a scan anyway, so the open's peak measured 1.02x the file either
/// way.
pub(super) fn describe_pages(
    document: &PdfDocument<'_>,
    hooks: &dyn PdfHooks,
) -> Result<Vec<PdfPageDescriptor>, PdfError> {
    let pages = each_page(document, hooks)
        .enumerate()
        .map(|(index, page)| {
            let page = page?;
            Ok(PdfPageDescriptor {
                page_number: index + 1,
                label: page
                    .label()
                    .map(ToOwned::to_owned)
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or_else(|| (index + 1).to_string()),
                width_points: page.width().value,
                height_points: page.height().value,
                intrinsic_rotation_degrees: page
                    .rotation()
                    .map(|rotation| rotation.as_degrees())
                    .unwrap_or(0.0),
            })
        })
        .collect::<Result<Vec<_>, PdfError>>()?;
    if pages.is_empty() {
        return Err(PdfError::new(
            PdfErrorKind::Malformed,
            "PDF contains no pages.",
        ));
    }
    Ok(pages)
}

/// The raster pdfium-render allocates for a page rendered `target_width_px`
/// wide: it keeps the aspect ratio and rounds each side (`apply_to_page` in
/// the vendored render config). `None` for a page with no usable area.
fn render_size(width_points: f32, height_points: f32, target_width_px: u32) -> Option<(u64, u64)> {
    let usable = |side: f32| side.is_finite() && side > 0.0;
    if !usable(width_points) || !usable(height_points) {
        return None;
    }
    let scale = target_width_px as f32 / width_points;
    // Float-to-int casts saturate, so a hostile aspect ratio cannot wrap.
    Some((
        (width_points * scale).round() as u64,
        (height_points * scale).round() as u64,
    ))
}

/// What a display caller, who picks the render width, can do about a
/// refusal.
pub(super) const DISPLAY_RENDER_REMEDY: &str = "Request a narrower render.";

/// Refuse, before PDFium allocates anything, a raster over
/// [`MAX_RENDER_PIXELS`]. Every raster the app asks PDFium for goes through
/// here: display renders (the core's `PdfDocument::render_page`, which the host's
/// agent previews and OCR rasters use too) and the write path's
/// verification renders. `remedy` tells the caller what it can do instead;
/// a host caller with a fixed width restates the `LimitExceeded` refusal
/// with its own remedy.
pub(super) fn check_render_budget(
    page_number: usize,
    width_points: f32,
    height_points: f32,
    target_width_px: u32,
    remedy: &str,
) -> Result<(), PdfError> {
    let (width, height) =
        render_size(width_points, height_points, target_width_px).ok_or_else(|| {
            PdfError::new(
                PdfErrorKind::Malformed,
                format!("Could not render PDF page {page_number}: the page has no area."),
            )
        })?;
    let pixels = width.saturating_mul(height);
    if pixels > MAX_RENDER_PIXELS {
        return Err(PdfError::new(
            PdfErrorKind::LimitExceeded,
            format!(
                "{RENDER_BUDGET_REFUSAL}: page {page_number} at {target_width_px} px wide would \
                 be {width} x {height} = {pixels} pixels; the limit (limits.max_render_pixels) \
                 is {MAX_RENDER_PIXELS}. {remedy}"
            ),
        ));
    }
    Ok(())
}

pub(super) fn render_page_bitmap(
    document: &PdfDocument<'_>,
    page_number: usize,
    target_width_px: u32,
) -> Result<image::RgbaImage, PdfError> {
    let page = page_at(document, page_number)?;
    check_render_budget(
        page_number,
        page.width().value,
        page.height().value,
        target_width_px,
        DISPLAY_RENDER_REMEDY,
    )?;
    let bitmap = page
        .render_with_config(
            &PdfRenderConfig::new()
                .set_target_width(target_width_px as i32)
                // Pages composite over white. Stating it here keeps the
                // raster opaque whatever the encoder does with alpha.
                .set_clear_color(PdfColor::WHITE)
                .render_annotations(true)
                .render_form_data(true),
        )
        .map_err(|error| {
            PdfError::backend(format!("Could not render PDF page {page_number}: {error}"))
        })?;
    let image = bitmap.as_image().map_err(|error| {
        PdfError::backend(format!("Could not convert rendered PDF page: {error}"))
    })?;
    Ok(image.into_rgba8())
}

pub(super) fn page_content_of(
    document: &PdfDocument<'_>,
    page_number: usize,
) -> Result<PdfPageContent, PdfError> {
    let page = page_at(document, page_number)?;
    let text_spans = page_text_spans(&page);
    let links = page_links(&page);
    let annotations = collect_annotations_on_page(&page, page_number);
    Ok(PdfPageContent {
        page_number,
        text_spans,
        links,
        annotations,
    })
}

/// A page's links with a box and a target GlassPDF can name.
pub(super) fn page_links(page: &PdfPage<'_>) -> Vec<PdfLink> {
    page.links()
        .iter()
        .filter_map(|link| {
            let bbox = link.rect().ok().map(rect_to_bbox)?;
            let target = link
                .destination()
                .and_then(|destination| destination.page_index().ok())
                .and_then(|page_index| usize::try_from(page_index).ok())
                .map(|page_index| PdfLinkTarget::InternalPage {
                    page_number: page_index + 1,
                })
                .or_else(|| {
                    link.action()
                        .and_then(|action| action.as_uri_action()?.uri().ok())
                        .filter(|uri| !uri.trim().is_empty())
                        .map(|uri| PdfLinkTarget::ExternalUrl { uri })
                })?;
            Some(PdfLink { bbox, target })
        })
        .collect()
}

/// Every annotation on one page as this handle holds it. Reading generates
/// no appearance, so on a freshly opened handle `has_appearance` reports
/// what the bytes carry — what a strict viewer would find. Rendering a page
/// on the same handle first is different: pdfium's generator then fills
/// in-memory `/AP` entries for annotations the bytes lack one for (the very
/// mechanism the annotate path relies on before saving), and this read
/// reports those too. Callers that need the bytes' answer read before any
/// render, or from a fresh parse. Widgets and links are included (kinds
/// `widget` and `link`) so a reader that already draws those can skip them.
pub(super) fn collect_annotations_on_page(
    page: &PdfPage<'_>,
    page_number: usize,
) -> Vec<AnnotationInfo> {
    let annotations = page.annotations();
    let mut infos = Vec::with_capacity(annotations.len());
    for index in 0..annotations.len() {
        let Ok(annotation) = annotations.get(index) else {
            continue;
        };
        let annotation_type = annotation.annotation_type();
        let rect = annotation.bounds().map(rect_to_bbox).unwrap_or([0.0; 4]);
        let quads = if annotation.has_attachment_points() {
            let points = annotation.attachment_points();
            (0..points.len())
                .filter_map(|quad_index| points.get(quad_index).ok())
                .map(|quad| {
                    [
                        quad.x1().value,
                        quad.y1().value,
                        quad.x2().value,
                        quad.y2().value,
                        quad.x3().value,
                        quad.y3().value,
                        quad.x4().value,
                        quad.y4().value,
                    ]
                })
                .collect()
        } else {
            Vec::new()
        };
        let non_empty = |value: Option<String>| value.filter(|text| !text.is_empty());
        infos.push(AnnotationInfo {
            id: non_empty(annotation.name()),
            kind: AnnotationKind::from_pdfium(annotation_type),
            subtype: subtype_name(annotation_type),
            page: page_number as u32,
            index,
            rect,
            quads,
            contents: non_empty(annotation.contents()),
            author: non_empty(annotation.creator()),
            created: non_empty(annotation.creation_date()),
            modified: non_empty(annotation.modification_date()),
            printed: annotation.is_printed(),
            hidden: annotation.is_hidden(),
            has_appearance: annotation.objects().len() > 0,
        });
    }
    infos
}

/// Every match of `query` on one page, each as the boxes of its segments
/// (a hit that wraps a line has more than one). Page-scoped, so a common
/// word on earlier pages cannot exhaust a document-wide result cap.
pub(super) fn page_search_hits(
    page: &PdfPage<'_>,
    query: &str,
) -> Result<Vec<Vec<[f32; 4]>>, PdfError> {
    let page_text = page
        .text()
        .map_err(|error| PdfError::backend(format!("Could not read PDF text: {error}")))?;
    let search = page_text
        .search(query, &PdfSearchOptions::new())
        .map_err(|error| PdfError::backend(format!("Could not search PDF page: {error}")))?;
    Ok(search
        .iter(PdfSearchDirection::SearchForward)
        .map(|result| {
            result
                .iter()
                .map(|segment| rect_to_bbox(segment.bounds()))
                .collect()
        })
        .collect())
}

pub(super) fn search_in(
    document: &PdfDocument<'_>,
    hooks: &dyn PdfHooks,
    query: &str,
    max_results: usize,
) -> Result<Vec<PdfSearchHit>, PdfError> {
    let mut hits = Vec::new();
    for (index, page) in each_page(document, hooks).enumerate() {
        let page = page?;
        let page_text = page.text().map_err(|error| {
            PdfError::backend(format!(
                "Could not read PDF text for page {}: {error}",
                index + 1
            ))
        })?;
        let search = page_text
            .search(query, &PdfSearchOptions::new())
            .map_err(|error| {
                PdfError::backend(format!("Could not search PDF page {}: {error}", index + 1))
            })?;
        for result in search.iter(PdfSearchDirection::SearchForward) {
            let bboxes = result
                .iter()
                .map(|segment| rect_to_bbox(segment.bounds()))
                .collect::<Vec<_>>();
            hits.push(PdfSearchHit {
                page_number: index + 1,
                excerpt: search_excerpt(&all_text(&page_text), query),
                bboxes,
            });
            if hits.len() >= max_results {
                return Ok(hits);
            }
        }
    }
    Ok(hits)
}

pub(super) fn resolve_anchor_in(
    document: &PdfDocument<'_>,
    anchor: &PdfAnchor,
) -> Result<PdfResolvedAnchor, PdfError> {
    let PdfAnchor::Pdf {
        page_number,
        bbox,
        text,
    } = anchor;
    let page = page_at(document, *page_number).map_err(|error| error.context("PDF citation"))?;
    let bboxes = if let Some(bbox) = bbox {
        if !valid_bbox(*bbox) {
            return Err(PdfError::invalid(format!(
                "PDF citation has an invalid bounding box on page {page_number}."
            )));
        }
        vec![*bbox]
    } else if let Some(text) = text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        let page_text = page.text().map_err(|error| {
            PdfError::backend(format!(
                "Could not resolve text on PDF page {page_number}: {error}"
            ))
        })?;
        let search = page_text
            .search(text, &PdfSearchOptions::new())
            .map_err(|error| {
                PdfError::backend(format!("Could not resolve PDF text anchor: {error}"))
            })?;
        search
            .iter(PdfSearchDirection::SearchForward)
            .next()
            .map(|result| {
                result
                    .iter()
                    .map(|segment| rect_to_bbox(segment.bounds()))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(PdfResolvedAnchor {
        page_number: *page_number,
        bboxes,
        label: format!("Page {page_number}"),
    })
}

/// Every font the first `max_pages` pages' content draws text with, once
/// each, sorted: read from the text objects, and the form XObjects they
/// nest in, of this document, so a caller reports what a viewer will find
/// rather than what was asked for. Annotation appearance streams are not
/// page content and are not included.
pub(super) fn fonts_in(
    document: &PdfDocument<'_>,
    hooks: &dyn PdfHooks,
    max_pages: usize,
) -> Result<PdfFontCensus, PdfError> {
    let mut fonts = BTreeSet::new();
    let mut pages_checked = 0;
    for page in each_page_up_to(document, hooks, max_pages) {
        for object in page?.objects().iter() {
            collect_fonts(&object, &mut fonts, 0)?;
        }
        pages_checked += 1;
    }
    Ok(PdfFontCensus {
        fonts: fonts.into_iter().collect(),
        pages_checked,
        truncated: usize::try_from(document.pages().len()).unwrap_or(0) > pages_checked,
    })
}

/// Form XObjects nest. PDFium bounds the nesting it parses; this bounds the
/// walk too rather than trusting a hostile file, and says so when it stops:
/// a list that silently left out a nested face would not be what the PDF
/// embeds.
const MAX_FORM_DEPTH: usize = 32;

fn collect_fonts(
    object: &PdfPageObject<'_>,
    fonts: &mut BTreeSet<PdfFontUsage>,
    depth: usize,
) -> Result<(), PdfError> {
    if let Some(text) = object.as_text_object() {
        let font = text.font();
        let name = font.name();
        let embedded = font.is_embedded().map_err(|error| {
            PdfError::backend(format!(
                "Could not read whether font {name:?} is embedded: {error}"
            ))
        })?;
        fonts.insert(PdfFontUsage {
            name: without_subset_tag(&name),
            embedded,
        });
    } else if let Some(form) = object.as_x_object_form_object() {
        if depth >= MAX_FORM_DEPTH {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "Form XObjects nest deeper than {MAX_FORM_DEPTH} levels; the font list \
                     would be incomplete."
                ),
            ));
        }
        for index in form.as_range() {
            let child = form.get(index).map_err(|error| {
                PdfError::backend(format!(
                    "Could not read object {index} of a form XObject, so the font list would \
                     be incomplete: {error}"
                ))
            })?;
            collect_fonts(&child, fonts, depth + 1)?;
        }
    }
    Ok(())
}

/// `ABCDEF+Inter-Regular` → `Inter-Regular`: the tag names the subset, not
/// the face. An empty name stays visible as `(unnamed)`.
pub(super) fn without_subset_tag(name: &str) -> String {
    let face = match name.split_once('+') {
        Some((tag, face)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => face,
        _ => name,
    };
    if face.is_empty() {
        "(unnamed)".to_string()
    } else {
        face.to_string()
    }
}

pub(super) fn table_candidates_in(
    document: &PdfDocument<'_>,
    hooks: &dyn PdfHooks,
) -> Result<Vec<glass_tabular::TableCandidate>, PdfError> {
    let mut candidates = Vec::new();
    for (page_index, page) in each_page(document, hooks).enumerate() {
        let spans = page_text_spans(&page?);
        for (table_index, table) in detect_tables(page_index + 1, &spans)
            .into_iter()
            .enumerate()
        {
            candidates.push(table.candidate(table_index));
        }
    }
    Ok(candidates)
}

/// Capture one detected table, stamping the snapshot with the revision the
/// caller read it from. The caller owns the "did the source move under me"
/// check: only it knows whether the source is a file or immutable bytes.
pub(super) fn capture_table_in(
    document: &PdfDocument<'_>,
    hooks: &dyn PdfHooks,
    id: &str,
    source_hash: String,
) -> Result<glass_tabular::TableSnapshot, PdfError> {
    for (page_index, page) in each_page(document, hooks).enumerate() {
        let spans = page_text_spans(&page?);
        for (table_index, table) in detect_tables(page_index + 1, &spans)
            .into_iter()
            .enumerate()
        {
            if table.id(table_index) == id {
                return Ok(table.snapshot(table_index, source_hash));
            }
        }
    }
    Err(PdfError::invalid(
        "PDF table is not present in this source revision.",
    ))
}

#[derive(Debug, Clone)]
struct DetectedTable {
    page_number: usize,
    rows: Vec<Vec<PdfTextSpan>>,
    bbox: [f32; 4],
    confidence: f32,
}

impl DetectedTable {
    fn id(&self, index: usize) -> String {
        format!("pdf:{}:{}", self.page_number, index)
    }

    fn candidate(&self, index: usize) -> glass_tabular::TableCandidate {
        let column_count = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        glass_tabular::TableCandidate {
            id: self.id(index),
            source_kind: glass_tabular::TableSourceKind::Pdf,
            label: format!("Page {} table {}", self.page_number, index + 1),
            anchor: table_anchor(self.page_number, self.bbox),
            row_count: self.rows.len(),
            column_count,
            confidence: self.confidence,
            extraction_note: "Detected from aligned PDF text spans. Review values before relying on the exported spreadsheet."
                .to_string(),
            preview: self
                .rows
                .iter()
                .take(6)
                .map(|row| row.iter().map(|span| span.text.clone()).collect())
                .collect(),
        }
    }

    fn snapshot(&self, index: usize, source_hash: String) -> glass_tabular::TableSnapshot {
        let candidate = self.candidate(index);
        let table_anchor = candidate.anchor.clone();
        let cells = self
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row_index, row)| {
                let table_anchor = table_anchor.clone();
                row.iter()
                    .enumerate()
                    .map(move |(column_index, span)| glass_tabular::TableCell {
                        row_index,
                        column_index,
                        text: span.text.clone(),
                        row_span: 1,
                        column_span: 1,
                        anchor: glass_tabular::TableCellAnchor {
                            table: glass_tabular::TableAnchor {
                                bbox: Some(span.bbox),
                                ..table_anchor.clone()
                            },
                            row_index,
                            column_index,
                            text: Some(span.text.clone()),
                            paragraph_ids: None,
                        },
                    })
            })
            .collect();
        glass_tabular::TableSnapshot {
            candidate,
            source_hash,
            cells,
            diagnostics: vec![
                "Values came from the PDF text layer; scanned or ambiguous visual tables are intentionally not exported."
                    .to_string(),
            ],
        }
    }
}

fn table_anchor(page_number: usize, bbox: [f32; 4]) -> glass_tabular::TableAnchor {
    glass_tabular::TableAnchor {
        source_kind: glass_tabular::TableSourceKind::Pdf,
        page_number: Some(page_number),
        bbox: Some(bbox),
        part: None,
        table_ordinal: None,
    }
}

/// One page's text layer with the reader's spans located in it: the one
/// read both [`page_text_spans`] (the reader's selection, tables, overlay
/// checks) and a host's extraction build on, so a citation made from these
/// spans highlights exactly what the reader selects.
pub(super) fn text_layer_of(
    document: &PdfDocument<'_>,
    page_number: usize,
) -> Result<PdfTextLayer, PdfError> {
    let page = page_at(document, page_number)?;
    let text = page.text().map_err(|error| {
        PdfError::backend(format!(
            "Could not load the text layer of PDF page {page_number}: {error}"
        ))
    })?;
    let (text, spans) = locate_spans(positioned_chars(&text));
    Ok(PdfTextLayer {
        page_number,
        text,
        spans,
    })
}

/// The reader's spans: [`text_layer_of`]'s, without their locations. A
/// page whose text layer PDFium cannot load has none.
pub(super) fn page_text_spans(page: &PdfPage<'_>) -> Vec<PdfTextSpan> {
    let Ok(text) = page.text() else {
        return Vec::new();
    };
    locate_spans(positioned_chars(&text))
        .1
        .into_iter()
        .map(|located| located.span)
        .collect()
}

/// Every character of a page's text layer, in PDFium's order, whatever the
/// page's `/Rotate`. pdfium-render's `PdfPageText::all` reads only the text
/// inside the page's displayed size taken as a user-space rect, so on a
/// page turned 90 or 270 degrees it drops what lies outside that rect.
/// Measured 2026-09-30: it read nothing of `linked-annotated.pdf` page 2
/// (`/Rotate 90`), whose text layer holds "Second page needle", and nothing
/// of a `long.pdf` page after a 90-degree turn. Read page text with this,
/// never `all()`.
pub(super) fn all_text(text: &PdfPageText<'_>) -> String {
    join_surrogate_pairs(
        text.chars()
            .iter()
            .map(|character| (character.unicode_value(), ())),
    )
    .into_iter()
    .map(|(ch, _, _)| ch)
    .collect()
}

/// The characters a page's content draws, sorted: its text layer without
/// whitespace, which drops the spaces and line breaks PDFium generates
/// (measured 2026-09-30: every generated character in the corpus and the
/// W-9, upright or turned, is whitespace), and with PDFium's line-end
/// hyphen marker U+0002 read as '-'. Unlike the text in reading order, this
/// does not depend on how the page displays. Measured 2026-09-30 on the IRS
/// W-9 (`fixtures/pdf/real/fw9.pdf`): a 90- or 180-degree turn changes where
/// PDFium inserts spaces (`$5,0001` against `$5,000 1`), and at 180 degrees
/// a line-end hyphen that read as U+0002 reads as '-'.
pub(super) fn drawn_chars(text: &PdfPageText<'_>) -> Vec<char> {
    let mut chars: Vec<char> = all_text(text)
        .chars()
        .map(|ch| if ch == '\u{2}' { '-' } else { ch })
        .filter(|ch| !ch.is_whitespace())
        .collect();
    chars.sort_unstable();
    chars
}

/// Characters on `page` whose glyph box centre lies outside `rect`
/// (`[left, bottom, right, top]`, page user space). Whitespace and
/// characters with no usable box are not counted.
pub(super) fn chars_outside(page: &PdfPage<'_>, rect: [f32; 4]) -> usize {
    let Ok(text) = page.text() else {
        return 0;
    };
    let [left, bottom, right, top] = rect;
    positioned_chars(&text)
        .into_iter()
        .filter(|(ch, _)| !ch.is_whitespace())
        .filter_map(|(_, bbox)| bbox)
        .filter(|[x0, y0, x1, y1]| {
            let (x, y) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            x < left || x > right || y < bottom || y > top
        })
        .count()
}

/// Every character on `page` with a usable glyph box, whitespace left out,
/// in PDFium's order.
pub(super) fn boxed_glyphs(page: &PdfPage<'_>) -> Vec<(char, [f32; 4])> {
    let Ok(text) = page.text() else {
        return Vec::new();
    };
    positioned_chars(&text)
        .into_iter()
        .filter(|(ch, _)| !ch.is_whitespace())
        .filter_map(|(ch, bbox)| Some((ch, bbox?)))
        .collect()
}

/// The union of the glyph boxes a text object draws on its page, or `None`
/// when none is usable (an empty or invisible-only object).
pub(super) fn text_object_glyph_box(
    object: &PdfPageTextObject<'_>,
    text: &PdfPageText<'_>,
) -> Option<[f32; 4]> {
    let chars = object.chars(text).ok()?;
    let boxes: Vec<[f32; 4]> = chars.iter().filter_map(glyph_bbox).collect();
    (!boxes.is_empty()).then(|| union_bbox(boxes.into_iter()))
}

/// Every character of a text layer in PDFium's order, each with the union
/// of its usable glyph boxes (both halves' for a surrogate pair), or `None`.
/// PDFium's segment rectangles can overlap, and asking for the text inside
/// each rectangle repeats neighbouring glyphs (even inside a number), so
/// each character index is read once: geometry never chooses the text.
fn positioned_chars(text: &PdfPageText<'_>) -> Vec<(char, Option<[f32; 4]>)> {
    let chars = text.chars();
    let units = chars
        .iter()
        .map(|character| (character.unicode_value(), character));
    join_surrogate_pairs(units)
        .into_iter()
        .map(|(ch, first, second)| {
            let boxes: Vec<[f32; 4]> = std::iter::once(first)
                .chain(second)
                .filter_map(glyph_bbox)
                .collect();
            (
                ch,
                (!boxes.is_empty()).then(|| union_bbox(boxes.into_iter())),
            )
        })
        .collect()
}

fn glyph_bbox(character: PdfPageTextChar<'_>) -> Option<[f32; 4]> {
    character
        .tight_bounds()
        .ok()
        .map(rect_to_bbox)
        .filter(|bbox| valid_bbox(*bbox))
        .or_else(|| {
            character
                .loose_bounds()
                .ok()
                .map(rect_to_bbox)
                .filter(|bbox| valid_bbox(*bbox))
        })
}

/// One character per text-layer index — except where PDFium's `wchar_t` is
/// 16 bits (Windows). There a character outside the Basic Multilingual
/// Plane (an emoji, a rare CJK ideograph, a math letter) arrives as two
/// indices holding its UTF-16 surrogate halves, and `char::from_u32`
/// rejects each half, so the character vanished from positioned text. This
/// pairs a high half with the low half after it and hands back both source
/// items, so the caller can union both glyph boxes. A full code point (a
/// 32-bit `wchar_t`) passes through. NUL and an unpaired half, which name
/// no character, are dropped.
fn join_surrogate_pairs<T>(units: impl IntoIterator<Item = (u32, T)>) -> Vec<(char, T, Option<T>)> {
    const HIGH: std::ops::RangeInclusive<u32> = 0xD800..=0xDBFF;
    const LOW: std::ops::RangeInclusive<u32> = 0xDC00..=0xDFFF;
    let mut units = units.into_iter().peekable();
    let mut characters = Vec::new();
    while let Some((unit, item)) = units.next() {
        if HIGH.contains(&unit) {
            if let Some((low, low_item)) = units.next_if(|(next, _)| LOW.contains(next)) {
                if let Some(Ok(ch)) = char::decode_utf16([unit as u16, low as u16]).next() {
                    characters.push((ch, item, Some(low_item)));
                }
            }
            continue;
        }
        if let Some(ch) = char::from_u32(unit).filter(|ch| *ch != '\0') {
            characters.push((ch, item, None));
        }
    }
    characters
}

/// The page text, every character in order, and the positioned spans in
/// it. Characters split into words at whitespace; a word is positioned by
/// the union of its glyph boxes and joins the span before it when
/// [`joins_span`] says so. A word with no usable geometry stays in the text
/// but in no span, and the word after it starts a new span, so each span's
/// text is exactly the characters it covers. Leading and trailing layout
/// whitespace has no selection rectangle and is in no span.
fn locate_spans(
    chars: impl IntoIterator<Item = (char, Option<[f32; 4]>)>,
) -> (String, Vec<PdfLocatedSpan>) {
    let mut locator = SpanLocator::default();
    for (ch, bbox) in chars {
        if ch.is_whitespace() {
            locator.end_word();
            locator.separator.push(ch);
        } else {
            if locator.word.is_empty() {
                locator.word_start = locator.chars;
            }
            locator.word.push(ch);
            if let Some(bbox) = bbox {
                let bounds = locator.word_bounds.into_iter().chain([bbox]);
                locator.word_bounds = Some(union_bbox(bounds));
            }
        }
        locator.text.push(ch);
        locator.chars += 1;
    }
    locator.end_word();
    (locator.text, locator.spans)
}

#[derive(Default)]
struct SpanLocator {
    text: String,
    /// Characters (not bytes) in `text` so far.
    chars: usize,
    spans: Vec<PdfLocatedSpan>,
    word: String,
    word_start: usize,
    word_bounds: Option<[f32; 4]>,
    /// The whitespace since the last word ended.
    separator: String,
    /// The last word could not be positioned, so the next one may not join
    /// the span before it: that span would claim a word it does not show.
    after_unpositioned: bool,
}

impl SpanLocator {
    /// Close the current word, which ends at the current character.
    fn end_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.word);
        let separator = std::mem::take(&mut self.separator);
        let Some(bbox) = self.word_bounds.take() else {
            self.after_unpositioned = true;
            return;
        };
        let joinable = !std::mem::take(&mut self.after_unpositioned);
        match self
            .spans
            .last_mut()
            .filter(|previous| joinable && joins_span(previous.span.bbox, bbox, &separator))
        {
            Some(previous) => {
                previous.span.text.push_str(&separator);
                previous.span.text.push_str(&text);
                previous.span.bbox = union_bbox([previous.span.bbox, bbox].into_iter());
                previous.end_char = self.chars;
            }
            None => self.spans.push(PdfLocatedSpan {
                span: PdfTextSpan { text, bbox },
                start_char: self.word_start,
                end_char: self.chars,
            }),
        }
    }
}

/// Keep nearby words together for selection, but not table columns,
/// different lines, or vertically/reversely ordered text. Bounding boxes
/// remain axis-aligned; this does not infer PDF reading order.
fn joins_span(previous: [f32; 4], bbox: [f32; 4], separator: &str) -> bool {
    let height = (previous[3] - previous[1]).min(bbox[3] - bbox[1]);
    let overlap = previous[3].min(bbox[3]) - previous[1].max(bbox[1]);
    let gap = bbox[0] - previous[2];
    !separator.contains(['\r', '\n', '\t'])
        && overlap >= height * 0.6
        && gap >= -0.5
        && gap <= height * 0.75
}

/// Identify only repeated, aligned text rows. A PDF's drawing operators do
/// not encode tables, so this deliberately has a narrow acceptance rule.
fn detect_tables(page_number: usize, spans: &[PdfTextSpan]) -> Vec<DetectedTable> {
    let mut sorted = spans.to_vec();
    sorted.sort_by(|left, right| {
        center_y(right.bbox)
            .partial_cmp(&center_y(left.bbox))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                left.bbox[0]
                    .partial_cmp(&right.bbox[0])
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let mut rows = Vec::<Vec<PdfTextSpan>>::new();
    for span in sorted {
        if let Some(row) = rows.last_mut().filter(|row| {
            row.first()
                .is_some_and(|first| (center_y(first.bbox) - center_y(span.bbox)).abs() <= 4.5)
        }) {
            row.push(span);
        } else {
            rows.push(vec![span]);
        }
    }
    for row in &mut rows {
        row.sort_by(|left, right| {
            left.bbox[0]
                .partial_cmp(&right.bbox[0])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    let usable = rows
        .into_iter()
        .filter(|row| row.len() >= 2 && row.len() <= 16)
        .collect::<Vec<_>>();
    let mut tables = Vec::new();
    let mut start = 0;
    while start < usable.len() {
        let mut end = start + 1;
        while end < usable.len() && rows_align(&usable[start], &usable[end]) {
            end += 1;
        }
        let slice = &usable[start..end];
        if slice.len() >= 2 {
            let cell_count = slice.iter().map(Vec::len).sum::<usize>();
            let confidence = (0.55
                + (slice.len().saturating_sub(2) as f32 * 0.12)
                + (cell_count >= 9) as u8 as f32 * 0.08)
                .min(0.95);
            tables.push(DetectedTable {
                page_number,
                rows: slice.to_vec(),
                bbox: union_bbox(slice.iter().flatten().map(|span| span.bbox)),
                confidence,
            });
        }
        start = end.max(start + 1);
    }
    tables
}

fn center_y(bbox: [f32; 4]) -> f32 {
    (bbox[1] + bbox[3]) / 2.0
}

fn rows_align(reference: &[PdfTextSpan], candidate: &[PdfTextSpan]) -> bool {
    reference.len() == candidate.len()
        && reference
            .iter()
            .zip(candidate)
            .all(|(left, right)| (left.bbox[0] - right.bbox[0]).abs() <= 18.0)
}

fn union_bbox(mut bboxes: impl Iterator<Item = [f32; 4]>) -> [f32; 4] {
    let Some(first) = bboxes.next() else {
        return [0.0, 0.0, 0.0, 0.0];
    };
    bboxes.fold(first, |union, bbox| {
        [
            union[0].min(bbox[0]),
            union[1].min(bbox[1]),
            union[2].max(bbox[2]),
            union[3].max(bbox[3]),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positioned_text_preserves_source_characters_geometry_tables_and_raster() {
        let Some(document) = crate::corpus::open_fixture("overlapping-text.pdf") else {
            return;
        };
        let normalize = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let original = document.bytes().unwrap().to_vec();
        let raster_before = document.render_page(1, 600).unwrap();
        let plain = normalize(&document.plain_text().unwrap());
        assert_eq!(plain, "YoY 37.5% YoY -0.1% repeat repeat Turn");
        {
            let _guard = crate::operation_guard();
            let page = document.inner().pages().get(0).unwrap();
            let text = page.text().unwrap();
            let region_text = text
                .segments()
                .iter()
                .map(|segment| segment.text())
                .collect::<Vec<_>>()
                .join(" ");
            assert_ne!(
                normalize(&region_text),
                plain,
                "fixture must exercise overlapping segment rectangles"
            );
        }
        let content = document.page_content(1).unwrap();
        let spans = &content.text_spans;
        assert_eq!(
            normalize(
                &spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            plain
        );
        assert_eq!(
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<Vec<_>>(),
            ["YoY", "37.5%", "YoY", "-0.1%", "repeat repeat", "Turn"]
        );
        for span in spans {
            assert!(valid_bbox(span.bbox), "{span:?}");
            assert!(span.bbox[0] >= 0.0 && span.bbox[2] <= 300.0);
            assert!(span.bbox[1] >= 0.0 && span.bbox[3] <= 200.0);
            let anchor = document
                .resolve_anchor(&PdfAnchor::Pdf {
                    page_number: 1,
                    bbox: Some(span.bbox),
                    text: Some(span.text.clone()),
                })
                .unwrap();
            assert_eq!(anchor.bboxes, vec![span.bbox]);
        }
        let turned = spans.last().unwrap().bbox;
        assert!(turned[3] - turned[1] > turned[2] - turned[0]);
        assert_eq!(document.search("YoY", 10).unwrap().len(), 2);
        assert_eq!(document.search("repeat", 10).unwrap().len(), 2);
        let hits = document.search("37.5%", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].bboxes.iter().all(|bbox| valid_bbox(*bbox)));
        let candidates = document.table_candidates().unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].preview, [["YoY", "37.5%"], ["YoY", "-0.1%"]]);
        let table = document.capture_table(&candidates[0].id).unwrap();
        assert_eq!(
            table
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            ["YoY", "37.5%", "YoY", "-0.1%"]
        );
        assert!(table
            .cells
            .iter()
            .all(|cell| cell.anchor.table.bbox.is_some_and(valid_bbox)));
        assert_eq!(document.bytes().unwrap(), original);
        assert_eq!(document.render_page(1, 600).unwrap(), raster_before);
    }

    /// The text layer keeps every character, and each span's offsets name
    /// exactly its text. A word with no glyph geometry stays in the text, in
    /// no span, and the next word starts a new span: joining across it would
    /// have shown "one three" over characters that read "one two three".
    /// A line break ends a span however close the next word sits.
    #[test]
    fn located_spans_cover_exactly_their_text_and_never_hide_an_unpositioned_word() {
        let glyph = |x: f32, y: f32| Some([x, y, x + 5.0, y + 10.0]);
        let mut chars = Vec::new();
        let mut word = |text: &str, x: f32, y: f32, positioned: bool| {
            for (index, ch) in text.chars().enumerate() {
                let bbox = glyph(x + 6.0 * index as f32, y).filter(|_| positioned);
                chars.push((ch, bbox));
            }
        };
        word("one", 0.0, 0.0, true);
        word(" ", 18.0, 0.0, false);
        // Drawn with no usable geometry (a zero-size Type3 glyph, say), so
        // "three" sits close enough to "one" to join it.
        word("two", 18.0, 0.0, false);
        word(" ", 18.0, 0.0, false);
        word("three", 24.0, 0.0, true);
        word("\r\n", 54.0, 0.0, false);
        word("four", 60.0, 0.0, true);
        word(" ", 84.0, 0.0, false);
        word("five", 90.0, 0.0, true);

        let (text, spans) = locate_spans(chars);

        assert_eq!(text, "one two three\r\nfour five");
        let found: Vec<(&str, usize, usize)> = spans
            .iter()
            .map(|located| {
                (
                    located.span.text.as_str(),
                    located.start_char,
                    located.end_char,
                )
            })
            .collect();
        assert_eq!(
            found,
            [("one", 0, 3), ("three", 8, 13), ("four five", 15, 24)]
        );
        let characters: Vec<char> = text.chars().collect();
        for located in &spans {
            let covered: String = characters[located.start_char..located.end_char]
                .iter()
                .collect();
            assert_eq!(covered, located.span.text);
        }
        assert_eq!(spans[2].span.bbox, [60.0, 0.0, 113.0, 10.0]);
    }

    /// Where `wchar_t` is 16 bits (Windows), PDFium reports U+1F600 as two
    /// indices holding its surrogate halves. Both must become one character
    /// carrying both source items, so the caller unions both glyph boxes;
    /// a 32-bit unit passes through, and NUL and lone halves name nothing.
    #[test]
    fn surrogate_halves_join_into_one_character_carrying_both_glyphs() {
        let units = [
            (u32::from('A'), "a"),
            (0xD83D, "high"),
            (0xDE00, "low"),
            (u32::from(' '), "space"),
            (0x1F600, "full"),
            (0xDE00, "lone low"),
            (0xD83D, "lone high"),
            (u32::from('B'), "b"),
            (0, "nul"),
            (0xD83D, "trailing high"),
        ];
        assert_eq!(
            join_surrogate_pairs(units),
            vec![
                ('A', "a", None),
                ('\u{1F600}', "high", Some("low")),
                (' ', "space", None),
                ('\u{1F600}', "full", None),
                ('B', "b", None),
            ]
        );
    }

    /// The budget is checked against the raster pdfium-render will
    /// allocate, computed the way it computes it, before anything renders.
    /// Every standard paper size, either orientation, renders at the
    /// reader's widest request; a page over twice as tall as wide does not.
    #[test]
    fn render_budget_admits_standard_pages_at_the_widest_request_and_refuses_more() {
        assert_eq!(render_size(612.0, 792.0, 3200), Some((3200, 4141)));
        assert_eq!(render_size(0.0, 792.0, 3200), None);
        assert_eq!(render_size(612.0, f32::NAN, 3200), None);
        for (name, width, height) in [
            ("Letter", 612.0, 792.0),
            ("Legal", 612.0, 1008.0),
            ("Tabloid", 792.0, 1224.0),
            ("A4", 595.0, 842.0),
            ("A3", 842.0, 1191.0),
        ] {
            let fits =
                |width, height| check_render_budget(1, width, height, 3200, DISPLAY_RENDER_REMEDY);
            assert!(fits(width, height).is_ok(), "{name}");
            assert!(fits(height, width).is_ok(), "{name} landscape");
        }
        let error = check_render_budget(3, 612.0, 1400.0, 3200, DISPLAY_RENDER_REMEDY).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.starts_with(RENDER_BUDGET_REFUSAL), "{error}");
        assert!(error.message.contains("page 3"), "{error}");
        assert!(
            error.message.contains(&MAX_RENDER_PIXELS.to_string()),
            "{error}"
        );
        assert!(error.message.ends_with(DISPLAY_RENDER_REMEDY), "{error}");
        // The same page fits narrower, which is what the reader asks for.
        assert!(check_render_budget(3, 612.0, 1400.0, 2976, DISPLAY_RENDER_REMEDY).is_ok());
        // A hostile MediaBox is refused at any width, never allocated.
        assert_eq!(
            check_render_budget(1, 1.0, 14_400.0, 160, DISPLAY_RENDER_REMEDY)
                .unwrap_err()
                .kind,
            PdfErrorKind::LimitExceeded
        );
    }

    /// Found by the hostile-input corpus (`hostile_input`). pdfium-render's
    /// page iterator ends, silently, at the first page PDFium cannot load,
    /// and GlassPDF walked pages with it: a 120-page file whose page 68 was
    /// damaged (case 209, one `endobj` deleted) opened as a 67-page
    /// document, and plain text, search, fonts and table detection returned
    /// that prefix as if it were the whole file. Nothing crashed; the
    /// corpus's page-count check saw it.
    ///
    /// Here the middle page of three is not a dictionary. Opening from bytes
    /// now refuses and names it, as Workroom's text extraction already did,
    /// and so does every read that reaches it through the lazy reader, which
    /// opens without describing its pages first.
    #[test]
    fn an_unloadable_page_refuses_open_instead_of_truncating_the_document() {
        use super::super::write::tests::{assemble_pdf, stream};
        let page = |contents: usize| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents {contents} 0 R \
                 /Resources << /Font << /F1 5 0 R >> >> >>"
            )
        };
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 6 0 R] /Count 3 >>".into(),
            page(7),
            "(not a page)".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
            page(8),
            stream("BT /F1 12 Tf 20 100 Td (first page) Tj ET"),
            stream("BT /F1 12 Tf 20 100 Td (third page needle) Tj ET"),
        ]);
        match crate::PdfDocument::open(bytes.clone()) {
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("UNVERIFIED unloadable-page refusal: PDFium unavailable: {error}");
                return;
            }
            Err(error) => {
                assert_eq!(error.kind, PdfErrorKind::Malformed, "{error}");
                assert!(error.message.contains("page 2"), "{error}");
            }
            Ok(document) => panic!(
                "opened as {} of 3 pages; search for the third page's text returned {:?}",
                document.page_count(),
                document.search("third page needle", 5)
            ),
        }
        // The lazy reader opens it, as the host's per-call path reads do,
        // and every read that reaches page 2 refuses it the same way.
        let lazy = crate::PdfDocument::open_reader(std::io::Cursor::new(bytes))
            .expect("the reader constructor loads no page");
        assert_eq!(lazy.page_count(), 3);
        let refused = |read: &str, result: Result<String, PdfError>| match result {
            Err(error) => {
                assert_eq!(error.kind, PdfErrorKind::Malformed, "{read}: {error}");
                assert!(error.message.contains("page 2"), "{read}: {error}");
            }
            Ok(value) => panic!("{read} returned {value} without the third page"),
        };
        refused(
            "pages",
            lazy.pages().map(|pages| format!("{} pages", pages.len())),
        );
        refused(
            "search",
            lazy.search("third page needle", 5)
                .map(|hits| format!("{hits:?}")),
        );
        refused(
            "table_candidates",
            lazy.table_candidates()
                .map(|tables| format!("{} tables", tables.len())),
        );
        // The same damaged page, reached by one page or by a walk, is the
        // same kind: never InvalidRequest (a correct citation to fix) and
        // never Backend (an internal failure).
        refused(
            "resolve_anchor",
            lazy.resolve_anchor(&crate::PdfAnchor::Pdf {
                page_number: 2,
                bbox: Some([10.0, 10.0, 50.0, 50.0]),
                text: None,
            })
            .map(|resolved| format!("{resolved:?}")),
        );
        refused(
            "form_fields",
            lazy.form_fields()
                .map(|fields| format!("{} fields", fields.len())),
        );
        refused(
            "text_census",
            lazy.text_census().map(|census| format!("{census:?}")),
        );
        refused(
            "annotations",
            lazy.annotations()
                .map(|annotations| format!("{} annotations", annotations.len())),
        );
        // A page before the damaged one still reads: nothing walks past it.
        assert!(lazy.page_content(1).is_ok());
    }

    /// Whether `source` walks pages with pdfium-render's iterator. Comments
    /// are cut and whitespace removed first, so the chain rustfmt splits
    /// over lines (`document` / `.pages()` / `.iter()`, the open bug's own
    /// shape) counts like the one-line form. A walk through a named
    /// `PdfPages` binding (`let pages = document.pages(); pages.iter()`)
    /// still escapes it; this crate has no such binding.
    fn walks_pages_with_the_iterator(source: &str) -> bool {
        let code: String = source
            .lines()
            .flat_map(|line| line.split("//").next().unwrap_or_default().chars())
            .filter(|character| !character.is_whitespace())
            .collect();
        // Split, so this file does not match itself.
        code.contains(concat!(".pages()", ".iter()"))
    }

    /// The walks the test above cannot reach, because open now refuses such
    /// a file before they run (plain text, fonts, table capture, the text
    /// layer probe), are held to `each_page` here: no file of this crate
    /// may walk pages with the iterator that stops silently. A host cannot:
    /// it does not depend on pdfium-render.
    #[test]
    fn page_walks_use_each_page_not_the_iterator_that_stops_silently() {
        assert!(walks_pages_with_the_iterator(concat!(
            "let pages = document\n",
            "    .pages()\n",
            "    .iter()\n"
        )));
        let mut offenders = Vec::new();
        for path in crate::test_support::rust_sources("") {
            if walks_pages_with_the_iterator(&std::fs::read_to_string(&path).unwrap()) {
                offenders.push(path.display().to_string());
            }
        }
        assert!(
            offenders.is_empty(),
            "walk pages with each_page: {offenders:?}"
        );
    }

    /// End to end through PDFium: a real page over the budget is refused by
    /// a handle from bytes and one from a reader alike, and renders narrower.
    /// The write path's verification rasters are held to the same budget,
    /// so an annotation or a form fill on a strip 20 times taller than wide
    /// is refused rather than rastered at 1224 x 24480 — each through its
    /// own check (annotate's pre-save render, fill_form's widget crop) — and
    /// the refusal says what a fixed-width verification means, not "render
    /// narrower".
    #[test]
    fn render_budget_refuses_a_tall_page_through_pdfium_and_renders_it_narrower() {
        use super::super::write::tests::{assemble_pdf, stream};
        let page_of = |media_box: &str| {
            assemble_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
                format!("<< /Type /Page /Parent 2 0 R /MediaBox {media_box} /Contents 4 0 R >>"),
                stream("0 0 1 rg 10 10 50 50 re f"),
            ])
        };
        let bytes = page_of("[0 0 612 1400]");
        let document = match crate::PdfDocument::open(bytes.clone()) {
            Ok(document) => document,
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping render budget assertion: {error}");
                return;
            }
            Err(error) => panic!("open failed: {error}"),
        };
        let error = document.render_page(1, 3200).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.starts_with(RENDER_BUDGET_REFUSAL), "{error}");
        assert!(error.message.ends_with(DISPLAY_RENDER_REMEDY), "{error}");
        // The same refusal through the lazy reader the host's path reads use.
        let lazy = crate::PdfDocument::open_reader(std::io::Cursor::new(bytes)).unwrap();
        let error = lazy.render_page(1, 3200).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.starts_with(RENDER_BUDGET_REFUSAL), "{error}");
        assert_eq!(
            super::super::PdfLimits::CURRENT.max_render_pixels,
            MAX_RENDER_PIXELS
        );
        let png = document.render_page(1, 2976).unwrap();
        let raster = image::load_from_memory(&png).unwrap();
        assert_eq!(raster.width(), 2976);
        assert!(u64::from(raster.width()) * u64::from(raster.height()) <= MAX_RENDER_PIXELS);

        let strip = crate::PdfDocument::open(page_of("[0 0 100 2000]")).unwrap();
        let note: super::super::AnnotationOp = serde_json::from_value(serde_json::json!({
            "kind": "sticky_note", "page": 1, "at": [10, 10], "contents": "Too tall to verify"
        }))
        .unwrap();
        let error = strip.annotate(&[note]).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.starts_with(RENDER_BUDGET_REFUSAL), "{error}");
        assert!(error.message.contains("1224 px wide"), "{error}");
        assert!(
            error
                .message
                .ends_with(super::super::write::VERIFY_RENDER_REMEDY),
            "{error}"
        );
        // An overlay is written without a render, so the verification
        // budget leaves its text unverified rather than refusing the write.
        let text: super::super::OverlayOp = serde_json::from_value(serde_json::json!({
            "kind": "text", "page": 1, "x": 10, "y": 100, "text": "Tall"
        }))
        .unwrap();
        let (_, receipt) = strip
            .apply(&crate::PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![crate::PdfOperation::Overlay {
                    operations: vec![text],
                }],
            })
            .expect("an overlay past the verification budget is written");
        assert_eq!(
            receipt.verification.overlay_texts_unverified,
            vec!["Tall".to_string()]
        );
        assert!(!receipt.verification.passed);

        let form_strip = crate::PdfDocument::open(assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 2000] /Annots [6 0 R] \
             /Contents 4 0 R /Resources << /Font << /Helv 7 0 R >> >> >>"
                .to_string(),
            stream("BT /Helv 12 Tf 10 1930 Td (Name:) Tj ET"),
            "<< /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [10 1900 90 1920] /F 4 \
             /DA (/Helv 10 Tf 0 g) /P 3 0 R >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ]))
        .unwrap();
        let error = form_strip
            .fill_form(&std::collections::BTreeMap::from([(
                "name".to_string(),
                super::super::FieldValue::Text("Too tall to verify".to_string()),
            )]))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.starts_with(RENDER_BUDGET_REFUSAL), "{error}");
        assert!(
            error
                .message
                .ends_with(super::super::write::VERIFY_RENDER_REMEDY),
            "{error}"
        );
    }

    /// Fonts are read back from the page objects: a base-14 face is named
    /// and reported not embedded; an overlay's Inter is embedded.
    #[test]
    fn fonts_report_what_the_page_content_draws_with() {
        assert_eq!(without_subset_tag("ABCDEF+Inter-Regular"), "Inter-Regular");
        assert_eq!(without_subset_tag("Abcdef+Face"), "Abcdef+Face");
        assert_eq!(without_subset_tag(""), "(unnamed)");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fonts.pdf");
        std::fs::write(
            &path,
            crate::test_support::text_pdf("Fonts", "Helvetica body"),
        )
        .unwrap();
        let document = match crate::PdfDocument::open(std::fs::read(&path).unwrap()) {
            Ok(document) => document,
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping font read-back assertion: {error}");
                return;
            }
            Err(error) => panic!("open failed: {error}"),
        };
        let helvetica = PdfFontUsage {
            name: "Helvetica".to_string(),
            embedded: false,
        };
        assert_eq!(
            document.fonts(usize::MAX).unwrap().fonts,
            vec![helvetica.clone()]
        );
        let stamp: super::super::OverlayOp = serde_json::from_value(serde_json::json!({
            "kind": "text", "page": 1, "x": 72, "y": 300, "text": "Inter stamp"
        }))
        .unwrap();
        let (stamped, _) = document.overlay(&[stamp]).unwrap();
        let fonts = stamped.fonts(usize::MAX).unwrap().fonts;
        assert!(fonts.contains(&helvetica), "{fonts:?}");
        assert!(
            fonts
                .iter()
                .any(|font| font.name.contains("Inter") && font.embedded),
            "{fonts:?}"
        );
    }

    #[test]
    fn detects_repeated_aligned_text_rows_without_treating_prose_as_a_table() {
        let table_spans = vec![
            PdfTextSpan {
                text: "Region".to_string(),
                bbox: [72.0, 700.0, 112.0, 712.0],
            },
            PdfTextSpan {
                text: "Revenue".to_string(),
                bbox: [220.0, 700.0, 268.0, 712.0],
            },
            PdfTextSpan {
                text: "East".to_string(),
                bbox: [72.0, 678.0, 98.0, 690.0],
            },
            PdfTextSpan {
                text: "$12".to_string(),
                bbox: [220.0, 678.0, 244.0, 690.0],
            },
            PdfTextSpan {
                text: "West".to_string(),
                bbox: [72.0, 656.0, 100.0, 668.0],
            },
            PdfTextSpan {
                text: "$10".to_string(),
                bbox: [220.0, 656.0, 244.0, 668.0],
            },
        ];
        let tables = detect_tables(3, &table_spans);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].rows.len(), 3);
        assert_eq!(tables[0].candidate(0).id, "pdf:3:0");

        let prose = vec![
            PdfTextSpan {
                text: "One long sentence".to_string(),
                bbox: [72.0, 700.0, 190.0, 712.0],
            },
            PdfTextSpan {
                text: "that wraps naturally".to_string(),
                bbox: [72.0, 678.0, 210.0, 690.0],
            },
        ];
        assert!(detect_tables(1, &prose).is_empty());
    }
}

fn valid_bbox(bbox: [f32; 4]) -> bool {
    bbox.iter().all(|value| value.is_finite()) && bbox[2] > bbox[0] && bbox[3] > bbox[1]
}

fn rect_to_bbox(rect: PdfRect) -> [f32; 4] {
    [
        rect.left().value,
        rect.bottom().value,
        rect.right().value,
        rect.top().value,
    ]
}

fn search_excerpt(text: &str, query: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Pdfium's search result is authoritative. This helper only finds a
    // nearby display excerpt, so ASCII folding is preferable to Unicode
    // lowercasing: it preserves byte offsets for safe slicing.
    let Some(start) = normalized
        .to_ascii_lowercase()
        .find(&query.to_ascii_lowercase())
    else {
        return query.to_string();
    };
    let excerpt_start = normalized[..start]
        .char_indices()
        .rev()
        .nth(45)
        .map_or(0, |(i, _)| i);
    let tail = start.saturating_add(query.len());
    let excerpt_end = normalized[tail.min(normalized.len())..]
        .char_indices()
        .nth(80)
        .map_or(normalized.len(), |(i, _)| tail + i);
    let prefix = if excerpt_start > 0 { "…" } else { "" };
    let suffix = if excerpt_end < normalized.len() {
        "…"
    } else {
        ""
    };
    format!(
        "{prefix}{}{suffix}",
        &normalized[excerpt_start..excerpt_end]
    )
}

#[cfg(test)]
mod search_excerpt_tests {
    use super::*;

    #[test]
    fn search_excerpt_is_bounded_and_marks_trimmed_context() {
        let text = format!("{} needle {}", "a".repeat(100), "b".repeat(120));
        let excerpt = search_excerpt(&text, "needle");
        assert!(excerpt.starts_with('…'));
        assert!(excerpt.ends_with('…'));
        assert!(excerpt.contains("needle"));
        assert!(excerpt.len() < text.len());
    }
}
