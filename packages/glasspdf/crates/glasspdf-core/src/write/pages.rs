use std::collections::BTreeSet;

use super::*;
use crate::preservation::half_points;
use crate::PdfLinkTarget;

// ---------------------------------------------------------------------------
// Page organization
// ---------------------------------------------------------------------------
//
// Two kinds of page write. The retained ones (rotate, crop, delete, reorder,
// insert blank pages) mutate a scratch copy of one document, so its catalog
// survives: form fields, outline entries and internal links keep pointing at
// the same page objects wherever those pages move. Page labels do not follow:
// `/PageLabels` numbers pages by position, so after a move, delete or insert
// each position keeps its label (measured 2026-09-30 on linked-annotated.pdf,
// labels "i" and "7": reordering [2, 1] puts the old page 2 first, where it
// reads "i").
// Each is also a transaction op. The copying ones (split, merge, assemble)
// build a new document from pages of others, which carries none of that
// catalog; `AssembleReport` measures what was dropped.
//
// Every retained page write reads each output page back from the saved bytes
// and compares it with what the op must produce there, following the page
// map: the source page it shows (the characters its content draws), its
// displayed size (to half a point) and its rotation. An inserted page must
// be blank.

/// Refusal prefix for a page op whose page list names no page, a page out
/// of range, or one page twice.
fn page_list(what: &str, pages: &[u32], page_count: usize) -> Result<BTreeSet<u32>, PdfError> {
    if pages.is_empty() {
        return Err(PdfError::invalid(format!(
            "{what} needs at least one page; omit 'pages' for every page where the op allows it"
        )));
    }
    let mut set = BTreeSet::new();
    for &page in pages {
        if page == 0 || page as usize > page_count {
            return Err(PdfError::invalid(format!(
                "{what}: page {page} is out of range; the PDF has {page_count} page(s)"
            )));
        }
        if !set.insert(page) {
            return Err(PdfError::invalid(format!(
                "{what}: page {page} is listed twice"
            )));
        }
    }
    Ok(set)
}

/// The pages an op with an optional page list reaches: every page when the
/// list is absent.
pub(super) fn optional_page_list(
    what: &str,
    pages: Option<&[u32]>,
    page_count: usize,
) -> Result<BTreeSet<u32>, PdfError> {
    match pages {
        Some(pages) => page_list(what, pages, page_count),
        None => Ok((1..=page_count as u32).collect()),
    }
}

/// One output page as a page op must leave it.
#[derive(Debug, Clone, Copy)]
enum PagePlan {
    /// Source page `source` (1-based), turned by `turns` quarter turns
    /// clockwise and, when `crop` is given, cropped to that rect in its
    /// unrotated user space.
    Source {
        source: u32,
        turns: i64,
        crop: Option<[f32; 4]>,
    },
    /// A new page with no content, this size, unrotated.
    Blank { size: [f32; 2] },
}

/// One page's displayed geometry and text.
struct PageFacts {
    /// Displayed width and height, `/Rotate` applied, in points.
    size: [f32; 2],
    rotation_degrees: i64,
    /// The characters its content draws, sorted (see
    /// [`pdfium::drawn_chars`]).
    chars: Vec<char>,
}

/// Every page's facts, in order. Caller holds the PDFium guard.
fn page_facts(document: &PdfDocument) -> Result<Vec<PageFacts>, PdfError> {
    pdfium::each_page(document.inner(), document.hooks().as_ref())
        .map(|page| {
            let page = page?;
            let chars = page
                .text()
                .map(|text| pdfium::drawn_chars(&text))
                .map_err(|error| PdfError::backend(format!("Could not read page text: {error}")))?;
            Ok(PageFacts {
                size: [page.width().value, page.height().value],
                rotation_degrees: page
                    .rotation()
                    .map(|rotation| rotation.as_degrees() as i64)
                    .unwrap_or(0),
                chars,
            })
        })
        .collect()
}

/// A saved output page whose facts differ from what the op must produce.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PageMismatch {
    pub output_page: u32,
    /// The source page it should show; `None` for an inserted blank page.
    pub source_page: Option<u32>,
    /// Displayed `[width, height]` in points, `/Rotate` applied.
    pub expected_size_points: [f32; 2],
    pub found_size_points: [f32; 2],
    pub expected_rotation_degrees: i64,
    pub found_rotation_degrees: i64,
    /// Whether its text layer holds the characters the source page's
    /// content draws, in any order (none, for a blank page). Characters,
    /// not words or lines: PDFium's reading order and the spaces it
    /// inserts depend on how the page displays.
    pub text_as_expected: bool,
}

/// Read `output` back and compare every page with `plan`, one entry per
/// output page. A page count other than the plan's is an error: nothing
/// can be compared page for page. Returns the pages checked and each one
/// that differs.
fn check_pages(
    source: &PdfDocument,
    output: &PdfDocument,
    plan: &[PagePlan],
) -> Result<(u32, Vec<PageMismatch>), PdfError> {
    let _pdfium_guard = backend::operation_guard();
    if output.page_count() != plan.len() {
        return Err(PdfError::backend(format!(
            "The saved output has {} page(s); the page op must produce {}",
            output.page_count(),
            plan.len()
        )));
    }
    let was = page_facts(source)?;
    let is = page_facts(output)?;
    let mut mismatches = Vec::new();
    for (index, (step, found)) in plan.iter().zip(&is).enumerate() {
        let (source_page, size, rotation, chars) = match *step {
            PagePlan::Source {
                source,
                turns,
                crop,
            } => {
                let page = &was[source as usize - 1];
                let rotation = (page.rotation_degrees + 90 * turns).rem_euclid(360);
                let upright = match crop {
                    Some([left, bottom, right, top]) => [right - left, top - bottom],
                    // The displayed size, back to the unrotated one.
                    None if page.rotation_degrees % 180 != 0 => [page.size[1], page.size[0]],
                    None => page.size,
                };
                let size = if rotation % 180 != 0 {
                    [upright[1], upright[0]]
                } else {
                    upright
                };
                (Some(source), size, rotation, page.chars.as_slice())
            }
            PagePlan::Blank { size } => (None, size, 0, &[][..]),
        };
        let text_as_expected = found.chars == chars;
        if size.map(half_points) != found.size.map(half_points)
            || rotation != found.rotation_degrees
            || !text_as_expected
        {
            mismatches.push(PageMismatch {
                output_page: index as u32 + 1,
                source_page,
                expected_size_points: size,
                found_size_points: found.size,
                expected_rotation_degrees: rotation,
                found_rotation_degrees: found.rotation_degrees,
                text_as_expected,
            });
        }
    }
    Ok((plan.len() as u32, mismatches))
}

/// Where each source page lands in `plan`'s output: `map[i]` is the output
/// page of source page `i + 1`, `None` when the plan drops it.
fn page_map_of(plan: &[PagePlan], page_count: usize) -> Vec<Option<u32>> {
    let mut map = vec![None; page_count];
    for (index, step) in plan.iter().enumerate() {
        if let PagePlan::Source { source, .. } = step {
            map[*source as usize - 1] = Some(index as u32 + 1);
        }
    }
    map
}

/// What deleting, reordering or inserting pages did, read back from the
/// saved bytes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PageOpsReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub page_count_before: u32,
    pub page_count_after: u32,
    /// `page_map[i]` is the output page of source page `i + 1`; `None` when
    /// the op deleted it.
    pub page_map: Vec<Option<u32>>,
    /// Output pages read back and compared with the source page the map
    /// puts there (text, displayed size, rotation), or checked blank: every
    /// output page.
    pub pages_checked: u32,
    /// Each checked page that differs. Empty for a correct op.
    pub mismatches: Vec<PageMismatch>,
    pub note: &'static str,
}

/// What rotating pages did, read back from the saved bytes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RotateReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub degrees: i64,
    /// The pages turned, as given; `None` is every page.
    pub pages: Option<Vec<u32>>,
    pub page_count: u32,
    /// Output pages compared with their source: turned pages must show the
    /// new rotation and swapped size, every other page its own.
    pub pages_checked: u32,
    pub mismatches: Vec<PageMismatch>,
}

/// What cropping pages did, read back from the saved bytes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CropReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    /// `[left, bottom, right, top]` in the pages' unrotated user space.
    pub rect: [f32; 4],
    /// The pages cropped, as given; `None` is every page.
    pub pages: Option<Vec<u32>>,
    pub page_count: u32,
    /// Output pages compared with their source: cropped pages must show
    /// the rect's size, every page its own text and rotation.
    pub pages_checked: u32,
    pub mismatches: Vec<PageMismatch>,
    /// Characters on the cropped pages whose glyph box centre lies outside
    /// the rect. They are hidden, not removed: still in the bytes and in
    /// PDFium's text layer.
    pub text_outside_crop_retained: usize,
    /// Always false: a crop sets `/CropBox` only.
    pub content_removal_performed: bool,
    pub note: &'static str,
}

const DELETE_NOTE: &str = "Deleted pages leave the page tree. Their form fields are no longer \
     listed, but the AcroForm /Fields array keeps orphaned entries for them; outline entries and \
     links that pointed at them no longer resolve. Page labels stay by position: the pages after \
     a deleted one take the labels of the positions they move to. Not redaction: resources other \
     pages share stay in the file.";
const MOVE_NOTE: &str = "Pages move within the page tree, so form fields, outline entries and \
     internal links keep their pages and follow them to their new numbers. Page labels do not: \
     they stay by position, so a moved page takes the label of its new position.";
const CROP_NOTE: &str = "Crop sets /CropBox only: it hides what lies outside the rect and \
     removes nothing. That text stays in the file, where PDFium and pypdf still extract it \
     (Apple's PDFKit does not). Use redaction, not crop, to remove content.";

/// A page size a caller may ask for, in points: PDF 1.7 Annex C's limits
/// for user unit 1.
const PAGE_SIDE_POINTS: std::ops::RangeInclusive<f32> = 3.0..=14_400.0;

impl PdfDocument {
    /// One new document per page, in order, with a [`SplitReport`] of what
    /// the copies dropped. Each part is a new, unencrypted document, so an
    /// encrypted source is refused: its parts would drop the source's `/P`.
    pub fn split(&self) -> Result<(Vec<PdfDocument>, SplitReport), PdfError> {
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("split", PdfWritePermission::Assemble)?;
        self.ensure_unencrypted_for_new_document("split")?;
        let source = self.inner();
        let page_count = source.pages().len();
        if page_count == 0 {
            return Err(PdfError::new(
                PdfErrorKind::Malformed,
                "The PDF has no pages to split",
            ));
        }
        let mut parts = Vec::with_capacity(page_count as usize);
        for index in 0..page_count {
            crate::hooks::check_cancelled(self.hooks().as_ref())?;
            let mut single = backend::create_document()?;
            single
                .pages_mut()
                .copy_page_range_from_document(source, index..=index, 0)
                .map_err(|error| {
                    PdfError::backend(format!("Could not copy page {}: {error}", index + 1))
                })?;
            // Split refuses an encrypted source: its parts are new, unencrypted
            // documents that need no password.
            parts.push(save_as_document(&single, self.hooks(), None)?);
        }
        let mut census = PageCopyCensus::default();
        census.count_input(self, &(1..=parts.len() as u32).collect::<Vec<_>>())?;
        for part in &parts {
            census.count_output(part)?;
        }
        let report = SplitReport {
            source_revision: self.revision()?.clone(),
            parts: parts.len() as u32,
            census,
            note: SPLIT_NOTE,
        };
        Ok((parts, report))
    }

    /// Rotate `pages` (every page when `None`) by `degrees`, a multiple of
    /// 90, clockwise, into a new document.
    pub fn rotate(
        &self,
        degrees: i64,
        pages: Option<&[u32]>,
    ) -> Result<(PdfDocument, RotateReport), PdfError> {
        let quarter_turns = match degrees.rem_euclid(360) {
            0 => 0,
            90 => 1,
            180 => 2,
            270 => 3,
            _ => {
                return Err(PdfError::invalid(format!(
                    "rotate needs a multiple of 90 degrees; got {degrees}"
                )))
            }
        };
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("rotate", PdfWritePermission::Assemble)?;
        let turned = optional_page_list("rotate", pages, self.page_count())?;
        let scratch = self.scratch()?;
        for (index, page) in pdfium::each_page(&scratch, self.hooks().as_ref()).enumerate() {
            let mut page = page?;
            if !turned.contains(&(index as u32 + 1)) {
                continue;
            }
            let current = page.rotation().unwrap_or(PdfPageRenderRotation::None);
            let turns = (rotation_turns(current) + quarter_turns) % 4;
            page.set_rotation(turns_rotation(turns));
        }
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        let plan: Vec<PagePlan> = (1..=self.page_count() as u32)
            .map(|source| PagePlan::Source {
                source,
                turns: if turned.contains(&source) {
                    quarter_turns
                } else {
                    0
                },
                crop: None,
            })
            .collect();
        let (pages_checked, mismatches) = check_pages(self, &output, &plan)?;
        let report = RotateReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            degrees,
            pages: pages.map(<[u32]>::to_vec),
            page_count: output.page_count() as u32,
            pages_checked,
            mismatches,
        };
        Ok((output, report))
    }

    /// Delete `pages` into a new document. Refuses deleting every page.
    /// "Extract" is the complement's deletion, which keeps the catalog
    /// (forms, outline, links to kept pages), unlike [`Self::assemble`].
    pub fn delete_pages(&self, pages: &[u32]) -> Result<(PdfDocument, PageOpsReport), PdfError> {
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("delete_pages", PdfWritePermission::Assemble)?;
        let deleted = page_list("delete_pages", pages, self.page_count())?;
        if deleted.len() == self.page_count() {
            return Err(PdfError::invalid(format!(
                "delete_pages would delete all {} page(s); a PDF needs at least one. Nothing \
                 was written.",
                self.page_count()
            )));
        }
        let scratch = self.scratch()?;
        // Last first, so each index still names the page it named.
        for &page in deleted.iter().rev() {
            crate::hooks::check_cancelled(self.hooks().as_ref())?;
            pdfium::page_at(&scratch, page as usize)?
                .delete()
                .map_err(|error| {
                    PdfError::backend(format!("Could not delete page {page}: {error}"))
                })?;
        }
        let plan: Vec<PagePlan> = (1..=self.page_count() as u32)
            .filter(|page| !deleted.contains(page))
            .map(|source| PagePlan::Source {
                source,
                turns: 0,
                crop: None,
            })
            .collect();
        self.finish_page_op(scratch, &plan, DELETE_NOTE)
    }

    /// Put the pages in `order` into a new document: `order[k]` is the
    /// source page that becomes page `k + 1`, and `order` must be a
    /// permutation of every page number. The pages move in place, so the
    /// catalog follows them.
    pub fn reorder_pages(&self, order: &[u32]) -> Result<(PdfDocument, PageOpsReport), PdfError> {
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("reorder_pages", PdfWritePermission::Assemble)?;
        let page_count = self.page_count();
        page_list("reorder_pages", order, page_count)?;
        if order.len() != page_count {
            return Err(PdfError::invalid(format!(
                "reorder_pages needs every page exactly once: 'order' names {} of {page_count} \
                 page(s). Nothing was written.",
                order.len()
            )));
        }
        let mut scratch = self.scratch()?;
        let indices: Vec<PdfPageIndex> =
            order.iter().map(|page| *page as PdfPageIndex - 1).collect();
        scratch
            .pages_mut()
            .move_pages(&indices, 0)
            .map_err(|error| PdfError::backend(format!("Could not reorder pages: {error}")))?;
        let plan: Vec<PagePlan> = order
            .iter()
            .map(|&source| PagePlan::Source {
                source,
                turns: 0,
                crop: None,
            })
            .collect();
        self.finish_page_op(scratch, &plan, MOVE_NOTE)
    }

    /// Insert `count` blank pages after page `after` (0: before page 1)
    /// into a new document. Each is `width_points` × `height_points`; a side
    /// not given is the displayed size of page `after` (page 1 when `after`
    /// is 0).
    pub fn insert_blank_pages(
        &self,
        after: u32,
        count: u32,
        width_points: Option<f32>,
        height_points: Option<f32>,
    ) -> Result<(PdfDocument, PageOpsReport), PdfError> {
        let limit = PdfLimits::CURRENT.max_inserted_pages;
        if count == 0 {
            return Err(PdfError::invalid(
                "insert_blank_pages needs a count of at least 1",
            ));
        }
        if count as usize > limit {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "insert_blank_pages asks for {count} pages; the limit \
                     (limits.max_inserted_pages) is {limit}. Nothing was written."
                ),
            ));
        }
        for (side, value) in [
            ("width_points", width_points),
            ("height_points", height_points),
        ] {
            if let Some(value) = value.filter(|value| !PAGE_SIDE_POINTS.contains(value)) {
                return Err(PdfError::invalid(format!(
                    "insert_blank_pages: {side} {value} is outside {}..={} points",
                    PAGE_SIDE_POINTS.start(),
                    PAGE_SIDE_POINTS.end()
                )));
            }
        }
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("insert_blank_pages", PdfWritePermission::Assemble)?;
        let page_count = self.page_count() as u32;
        if after > page_count {
            return Err(PdfError::invalid(format!(
                "insert_blank_pages: 'after' {after} is past the last page; the PDF has \
                 {page_count} page(s)"
            )));
        }
        let neighbour = pdfium::page_at(self.inner(), after.max(1) as usize)?;
        let size = [
            width_points.unwrap_or(neighbour.width().value),
            height_points.unwrap_or(neighbour.height().value),
        ];
        drop(neighbour);
        let mut scratch = self.scratch()?;
        for offset in 0..count {
            scratch
                .pages_mut()
                .create_page_at_index(
                    PdfPagePaperSize::Custom(PdfPoints::new(size[0]), PdfPoints::new(size[1])),
                    (after + offset) as PdfPageIndex,
                )
                .map_err(|error| {
                    PdfError::backend(format!("Could not insert a blank page: {error}"))
                })?;
        }
        let blank = std::iter::repeat_n(PagePlan::Blank { size }, count as usize);
        let plan: Vec<PagePlan> = (1..=after)
            .map(|source| PagePlan::Source {
                source,
                turns: 0,
                crop: None,
            })
            .chain(blank)
            .chain((after + 1..=page_count).map(|source| PagePlan::Source {
                source,
                turns: 0,
                crop: None,
            }))
            .collect();
        self.finish_page_op(scratch, &plan, MOVE_NOTE)
    }

    /// Save a delete, reorder or insert, then check every output page
    /// against `plan`.
    fn finish_page_op(
        &self,
        scratch: PdfiumDocument<'static>,
        plan: &[PagePlan],
        note: &'static str,
    ) -> Result<(PdfDocument, PageOpsReport), PdfError> {
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        drop(scratch);
        let (pages_checked, mismatches) = check_pages(self, &output, plan)?;
        let report = PageOpsReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            page_count_before: self.page_count() as u32,
            page_count_after: output.page_count() as u32,
            page_map: page_map_of(plan, self.page_count()),
            pages_checked,
            mismatches,
            note,
        };
        Ok((output, report))
    }

    /// Crop `pages` (every page when `None`) to `rect`, `[left, bottom,
    /// right, top]` in each page's unrotated user space (the space overlay
    /// and inspect's geometry use), which must lie inside its MediaBox.
    /// Visual only: nothing outside the rect is removed, and the report
    /// counts the characters it hides.
    pub fn crop(
        &self,
        rect: [f32; 4],
        pages: Option<&[u32]>,
    ) -> Result<(PdfDocument, CropReport), PdfError> {
        let [left, bottom, right, top] = rect;
        if !rect.iter().all(|value| value.is_finite()) || right - left < 1.0 || top - bottom < 1.0 {
            return Err(PdfError::invalid(format!(
                "crop needs a rect [left, bottom, right, top] at least 1 point wide and tall; \
                 got {rect:?}"
            )));
        }
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("crop", PdfWritePermission::ModifyContents)?;
        let cropped = optional_page_list("crop", pages, self.page_count())?;
        let mut text_outside_crop_retained = 0;
        for &page_number in &cropped {
            let page = pdfium::page_at(self.inner(), page_number as usize)?;
            let media = page.boundaries().media().map_err(|error| {
                PdfError::backend(format!(
                    "Could not read page {page_number}'s MediaBox: {error}"
                ))
            })?;
            let media = media.bounds;
            // Half a point of slack for a MediaBox written with decimals.
            if left < media.left().value - 0.5
                || bottom < media.bottom().value - 0.5
                || right > media.right().value + 0.5
                || top > media.top().value + 0.5
            {
                return Err(PdfError::invalid(format!(
                    "crop rect {rect:?} is not inside page {page_number}'s MediaBox [{}, {}, {}, \
                     {}]. Nothing was written.",
                    media.left().value,
                    media.bottom().value,
                    media.right().value,
                    media.top().value
                )));
            }
            text_outside_crop_retained += pdfium::chars_outside(&page, rect);
        }
        let scratch = self.scratch()?;
        for &page_number in &cropped {
            crate::hooks::check_cancelled(self.hooks().as_ref())?;
            let mut page = pdfium::page_at(&scratch, page_number as usize)?;
            page.boundaries_mut()
                .set_crop(PdfRect::new_from_values(bottom, left, top, right))
                .map_err(|error| {
                    PdfError::backend(format!("Could not crop page {page_number}: {error}"))
                })?;
        }
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        drop(scratch);
        let plan: Vec<PagePlan> = (1..=self.page_count() as u32)
            .map(|source| PagePlan::Source {
                source,
                turns: 0,
                crop: cropped.contains(&source).then_some(rect),
            })
            .collect();
        let (pages_checked, mismatches) = check_pages(self, &output, &plan)?;
        let report = CropReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            rect,
            pages: pages.map(<[u32]>::to_vec),
            page_count: output.page_count() as u32,
            pages_checked,
            mismatches,
            text_outside_crop_retained,
            content_removal_performed: false,
            note: CROP_NOTE,
        };
        Ok((output, report))
    }
}

// ---------------------------------------------------------------------------
// Assembly: pages of several documents copied into a new one
// ---------------------------------------------------------------------------

/// Pages of one document for [`PdfDocument::assemble`]: `pages` in the
/// order given (a page may repeat), or every page when `None`.
#[derive(Debug, Clone, Copy)]
pub struct PdfPagePick<'a> {
    pub document: &'a PdfDocument,
    pub pages: Option<&'a [u32]>,
}

/// What copying pages into a new document keeps of their inputs' catalogs,
/// counted on the picked input pages (`_before`) and on the saved output
/// (`_after`). PDFium carries a page's content and annotations, widgets
/// included, but not the AcroForm that makes a widget a field, the outline,
/// a link's `/Dest` or the `/PageLabels` tree. Every copying write reports
/// one of these, so none of those drops goes unreported.
#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PageCopyCensus {
    /// Form fields listed on the picked pages of every input.
    pub form_fields_before: usize,
    /// Form fields the output lists.
    pub form_fields_after: usize,
    /// Outline entries across every input, each counted up to
    /// [`OUTLINE_COUNT_CAP`].
    pub outline_items_before: usize,
    /// Outline entries the output has.
    pub outline_items_after: usize,
    /// Links on the picked pages that point at a page of their own
    /// document.
    pub internal_links_before: usize,
    /// Links in the output that point at one of its pages. PDFium's import
    /// keeps a destination only when its target page was copied earlier in
    /// the same input, pointing it at the target's new position; it drops
    /// every other (measured 2026-11-13 on `linked-annotated.pdf`, whose
    /// page 1 links to page 2: picking [2, 1] keeps the link, copying
    /// [1, 2] or splitting loses it). The report counts, never predicts.
    pub internal_links_after: usize,
    /// Picked pages whose label differs from their page number.
    pub custom_page_labels_before: usize,
    /// Output pages whose label differs from their page number.
    pub custom_page_labels_after: usize,
}

impl PageCopyCensus {
    /// Caller holds the guard. Count the picked `pages` of one input; a
    /// page listed twice counts twice, as it is copied twice.
    fn count_input(&mut self, document: &PdfDocument, pages: &[u32]) -> Result<(), PdfError> {
        let fields = document.form_fields()?;
        let per_page = links_and_labels(document)?;
        for &page in pages {
            self.form_fields_before += fields.iter().filter(|field| field.page == page).count();
            let (internal_links, custom_label) = per_page[page as usize - 1];
            self.internal_links_before += internal_links;
            self.custom_page_labels_before += usize::from(custom_label);
        }
        self.outline_items_before += document.outline(OUTLINE_COUNT_CAP).items.len();
        Ok(())
    }

    /// Caller holds the guard. Count every page of one output.
    fn count_output(&mut self, document: &PdfDocument) -> Result<(), PdfError> {
        self.form_fields_after += document.form_fields()?.len();
        self.outline_items_after += document.outline(OUTLINE_COUNT_CAP).items.len();
        for (internal_links, custom_label) in links_and_labels(document)? {
            self.internal_links_after += internal_links;
            self.custom_page_labels_after += usize::from(custom_label);
        }
        Ok(())
    }
}

/// Caller holds the guard. Per page, in order: how many of its links point
/// at a page of the same document, and whether its label differs from its
/// page number (what `pages()` reports for a page without a label).
fn links_and_labels(document: &PdfDocument) -> Result<Vec<(usize, bool)>, PdfError> {
    pdfium::each_page(document.inner(), document.hooks().as_ref())
        .enumerate()
        .map(|(index, page)| {
            let page = page?;
            let internal_links = pdfium::page_links(&page)
                .iter()
                .filter(|link| matches!(link.target, PdfLinkTarget::InternalPage { .. }))
                .count();
            let custom_label = page.label().is_some_and(|label| {
                let label = label.trim();
                !label.is_empty() && label != (index + 1).to_string()
            });
            Ok((internal_links, custom_label))
        })
        .collect()
}

/// What an assembly kept of its inputs' catalogs: a [`PageCopyCensus`],
/// flattened in, measured on the inputs and the saved output, and whether
/// the output's `/Info` survived.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AssembleReport {
    pub output_revision: PdfRevision,
    pub inputs: usize,
    pub page_count: u32,
    #[serde(flatten)]
    pub census: PageCopyCensus,
    /// Whether the output's `/Info` title, author, subject and keywords
    /// equal the first input's. PDFium writes its own `/Info` for a new
    /// document, so they match only when the first input sets none of them.
    pub info_matches_first_input: bool,
    pub note: &'static str,
}

/// What a split kept of its source's catalog, a [`PageCopyCensus`] summed
/// over every part and flattened in.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SplitReport {
    pub source_revision: PdfRevision,
    /// One per source page.
    pub parts: u32,
    #[serde(flatten)]
    pub census: PageCopyCensus,
    pub note: &'static str,
}

const ASSEMBLE_NOTE: &str = "Pages are copied into a new document: content, annotations and \
     widgets come along, but the inputs' AcroForms, outlines, page labels and /Info do not, so \
     widgets are no longer form fields. A link to another page keeps its destination only when \
     that page was copied before it from the same input; internal_links_after counts the links \
     that still lead somewhere. Use delete_pages or reorder_pages inside one document to keep \
     form fields, outline entries and internal links on their pages; page labels there stay by \
     position.";

const SPLIT_NOTE: &str = "Each page is copied into a new document: its content and annotations \
     come along, but the source's AcroForm, outline, page labels, internal link destinations \
     and /Info do not, so widgets are no longer form fields and a link to another page leads \
     nowhere; the counts say how many of each the source had.";

/// How many outline entries [`PageCopyCensus`] counts per document before
/// it stops; a count past it reads as this cap.
pub(super) const OUTLINE_COUNT_CAP: usize = 10_000;

impl PdfDocument {
    /// Concatenate every page of `parts` in order into one new, unencrypted
    /// document, reporting what the copy dropped; an encrypted input is
    /// refused, since the output would drop its `/P`. The output carries
    /// the first part's hooks.
    pub fn merge(parts: &[&PdfDocument]) -> Result<(PdfDocument, AssembleReport), PdfError> {
        let picks: Vec<PdfPagePick<'_>> = parts
            .iter()
            .map(|document| PdfPagePick {
                document,
                pages: None,
            })
            .collect();
        Self::assemble(&picks)
    }

    /// Copy the picked pages of each part, in order, into one new,
    /// unencrypted document, reporting what the copy dropped (see
    /// [`AssembleReport`]). An encrypted or signed input is refused. The
    /// output carries the first part's hooks.
    pub fn assemble(parts: &[PdfPagePick<'_>]) -> Result<(PdfDocument, AssembleReport), PdfError> {
        if parts.is_empty() {
            return Err(PdfError::invalid("'paths' must contain at least one PDF"));
        }
        let _pdfium_guard = backend::operation_guard();
        let mut census = PageCopyCensus::default();
        let mut picked = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            let action = format!("merge (input {} of {})", index + 1, parts.len());
            part.document.ensure_rewrite_allowed()?;
            part.document
                .ensure_permitted(&action, PdfWritePermission::Assemble)?;
            part.document.ensure_unencrypted_for_new_document(&action)?;
            let pages: Vec<u32> = match part.pages {
                Some(pages) => {
                    if pages.is_empty() {
                        return Err(PdfError::invalid(format!("{action}: 'pages' is empty")));
                    }
                    for &page in pages {
                        if page == 0 || page as usize > part.document.page_count() {
                            return Err(PdfError::invalid(format!(
                                "{action}: page {page} is out of range; it has {} page(s)",
                                part.document.page_count()
                            )));
                        }
                    }
                    pages.to_vec()
                }
                None => (1..=part.document.page_count() as u32).collect(),
            };
            census.count_input(part.document, &pages)?;
            picked.push(pages);
        }
        let mut assembled = backend::create_document()?;
        for (index, (part, pages)) in parts.iter().zip(&picked).enumerate() {
            crate::hooks::check_cancelled(part.document.hooks().as_ref())?;
            // One import per part: PDFium copies the objects an import's
            // pages share (fonts, images) once per call, so a call per page
            // copied them once per page. Measured 2026-09-30: merging a
            // 20-page file that shares one image grew it 19x that way. The
            // page list keeps its order and repeats.
            let page_list = pages
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let at = assembled.pages().len();
            assembled
                .pages_mut()
                .copy_pages_from_document(part.document.inner(), &page_list, at)
                .map_err(|error| {
                    PdfError::backend(format!(
                        "Could not copy the pages of input {}: {error}",
                        index + 1
                    ))
                })?;
        }
        // Assembly refuses encrypted inputs: the output is a new,
        // unencrypted document that needs no password.
        let first = parts[0].document;
        let output = save_as_document(&assembled, first.hooks(), None)?;
        drop(assembled);
        let info = |document: &PdfDocument| {
            let info = document.metadata();
            (info.title, info.author, info.subject, info.keywords)
        };
        census.count_output(&output)?;
        let report = AssembleReport {
            output_revision: output.revision()?.clone(),
            inputs: parts.len(),
            page_count: output.page_count() as u32,
            census,
            info_matches_first_input: info(&output) == info(first),
            note: ASSEMBLE_NOTE,
        };
        Ok((output, report))
    }
}

pub(super) fn rotation_turns(rotation: PdfPageRenderRotation) -> i64 {
    match rotation {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 1,
        PdfPageRenderRotation::Degrees180 => 2,
        PdfPageRenderRotation::Degrees270 => 3,
    }
}

fn turns_rotation(turns: i64) -> PdfPageRenderRotation {
    match turns.rem_euclid(4) {
        1 => PdfPageRenderRotation::Degrees90,
        2 => PdfPageRenderRotation::Degrees180,
        3 => PdfPageRenderRotation::Degrees270,
        _ => PdfPageRenderRotation::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::{fixture, open_fixture};
    use crate::{PdfLinkTarget, PdfOperation, PdfOperationOutcome, PdfTransaction};

    fn texts(document: &PdfDocument, pages: &[usize]) -> Vec<String> {
        pages
            .iter()
            .map(|page| document.text_layer(*page).unwrap().text)
            .collect()
    }

    fn long_page(number: u32) -> String {
        format!("Long fixture page {number:03} needle")
    }

    /// Whether `needle` is in `bytes` or in any of its streams, inflated
    /// when they are Flate-encoded (PDFium's save compresses page content).
    fn in_file(bytes: &[u8], needle: &[u8]) -> bool {
        use std::io::Read as _;
        let find = |haystack: &[u8], what: &[u8]| {
            haystack
                .windows(what.len())
                .position(|window| window == what)
        };
        let mut chunks = vec![bytes.to_vec()];
        let mut cursor = 0;
        while let Some(start) = find(&bytes[cursor..], b"stream") {
            let mut start = cursor + start + b"stream".len();
            // The keyword ends with CRLF or LF (PDFium writes CRLF).
            start += [&b"\r\n"[..], b"\n"]
                .iter()
                .find(|eol| bytes[start..].starts_with(eol))
                .map_or(0, |eol| eol.len());
            let Some(end) = find(&bytes[start..], b"endstream") else {
                break;
            };
            let mut inflated = Vec::new();
            if flate2::read::ZlibDecoder::new(&bytes[start..start + end])
                .read_to_end(&mut inflated)
                .is_ok()
            {
                chunks.push(inflated);
            }
            cursor = start + end + b"endstream".len();
        }
        chunks.iter().any(|chunk| find(chunk, needle).is_some())
    }

    fn png_size(png: &[u8]) -> (u32, u32) {
        let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        (side(16), side(20))
    }

    fn apply(
        document: &PdfDocument,
        edits: Vec<PdfOperation>,
    ) -> (PdfDocument, crate::PdfEditReceipt) {
        document
            .apply(&PdfTransaction {
                base_revision: Some(document.revision().unwrap().clone()),
                actor: None,
                edits,
            })
            .unwrap()
    }

    /// The page writes on documents: split gives one single-page document
    /// per page, merge concatenates them back, rotate turns every page, and
    /// the source handle is untouched throughout. (GlassWork's path
    /// adapters over these are tested in `glass_pdf::paths`.)
    #[test]
    fn split_merge_and_rotate_work_on_documents_and_leave_the_source_alone() {
        let Some(document) = open_fixture("long.pdf") else {
            return;
        };
        let before = document.bytes().unwrap().into_owned();
        let pages = document.page_count();
        let (parts, split_report) = document.split().unwrap();
        assert_eq!(parts.len(), pages);
        assert!(parts.iter().all(|part| part.page_count() == 1));
        // A plain text file has nothing for the copies to drop.
        assert_eq!(split_report.parts as usize, pages);
        assert_eq!(split_report.source_revision, *document.revision().unwrap());
        assert_eq!(
            serde_json::to_value(&split_report.census).unwrap(),
            serde_json::to_value(PageCopyCensus::default()).unwrap()
        );
        let (merged, report) = PdfDocument::merge(&parts.iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(merged.page_count(), pages);
        assert_eq!(report.page_count as usize, pages);
        assert_eq!(
            merged.text_census().unwrap().chars,
            document.text_census().unwrap().chars
        );
        let (rotated, report) = document.rotate(90, None).unwrap();
        assert_eq!(report.page_count as usize, pages);
        assert_eq!(report.pages_checked as usize, pages);
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
        assert_eq!(report.source_revision, *document.revision().unwrap());
        assert!(rotated
            .pages()
            .unwrap()
            .iter()
            .all(|page| page.intrinsic_rotation_degrees == 90.0));
        let error = document.rotate(45, None).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("multiple of 90"), "{error}");
        assert_eq!(document.bytes().unwrap(), before);
    }

    /// The acceptance cases on the 120-page fixture, each read back twice
    /// (the crate's page cache must answer repeated reads after a move):
    /// a reorder makes the page texts follow, deleting page 2 leaves 119
    /// pages, rotating page 5 turns only page 5, and two blank pages after
    /// page 10 give 122 pages. Every report checks every output page and
    /// finds nothing.
    #[test]
    fn page_ops_on_long_pdf_move_texts_and_counts_as_the_page_map_says() {
        let Some(document) = open_fixture("long.pdf") else {
            return;
        };
        let mut order: Vec<u32> = vec![3, 1, 2];
        order.extend(4..=120);
        let (reordered, report) = document.reorder_pages(&order).unwrap();
        for _ in 0..2 {
            assert_eq!(
                texts(&reordered, &[1, 2, 3, 4, 120]),
                [3, 1, 2, 4, 120].map(long_page)
            );
        }
        assert_eq!(report.page_map[..4], [Some(2), Some(3), Some(1), Some(4)]);
        assert_eq!(
            (report.page_count_before, report.page_count_after),
            (120, 120)
        );
        assert_eq!(report.pages_checked, 120);
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);

        let (deleted, report) = document.delete_pages(&[2]).unwrap();
        assert_eq!(deleted.page_count(), 119);
        for _ in 0..2 {
            assert_eq!(texts(&deleted, &[1, 2, 119]), [1, 3, 120].map(long_page));
        }
        assert_eq!(report.page_map[..3], [Some(1), None, Some(2)]);
        assert_eq!(report.pages_checked, 119);
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
        assert!(report.note.contains("orphaned"), "{}", report.note);

        let (rotated, report) = document.rotate(90, Some(&[5])).unwrap();
        let rotations: Vec<(usize, f32)> = rotated
            .pages()
            .unwrap()
            .iter()
            .filter(|page| page.intrinsic_rotation_degrees != 0.0)
            .map(|page| (page.page_number, page.intrinsic_rotation_degrees))
            .collect();
        assert_eq!(rotations, [(5, 90.0)]);
        assert_eq!(report.pages, Some(vec![5]));
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
        // The turned page keeps its text: pdfium-render's bounded read lost
        // all of it (see `pdfium::all_text`).
        assert_eq!(texts(&rotated, &[5]), [long_page(5)]);
        assert!(rotated.plain_text().unwrap().contains(&long_page(5)));

        let (inserted, report) = document.insert_blank_pages(10, 2, None, None).unwrap();
        assert_eq!(inserted.page_count(), 122);
        let described = inserted.pages().unwrap();
        for _ in 0..2 {
            assert_eq!(texts(&inserted, &[10, 11, 12, 13])[0], long_page(10));
            assert_eq!(texts(&inserted, &[11, 12]), ["", ""]);
            assert_eq!(texts(&inserted, &[13, 122]), [11, 120].map(long_page));
        }
        for blank in &described[10..12] {
            assert_eq!(
                (blank.width_points, blank.height_points),
                (described[9].width_points, described[9].height_points)
            );
        }
        assert_eq!(report.page_map[9..11], [Some(10), Some(13)]);
        assert_eq!(report.pages_checked, 122);
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
        let (sized, _) = document
            .insert_blank_pages(0, 1, Some(200.0), Some(100.0))
            .unwrap();
        let first = &sized.pages().unwrap()[0];
        assert_eq!((first.width_points, first.height_points), (200.0, 100.0));
        assert_eq!(texts(&sized, &[2]), [long_page(1)]);
        // The neighbour's displayed size: linked-annotated's page 2 is a
        // portrait page turned 90 degrees, so a blank after it is landscape.
        let linked = open_fixture("linked-annotated.pdf").unwrap();
        let (after_turned, report) = linked.insert_blank_pages(2, 1, None, None).unwrap();
        let blank = &after_turned.pages().unwrap()[2];
        assert_eq!(
            (
                blank.width_points,
                blank.height_points,
                blank.intrinsic_rotation_degrees
            ),
            (400.0, 300.0, 0.0)
        );
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
    }

    /// The checker the reports rest on: an output page that is not what the
    /// plan says is named, with what differs.
    #[test]
    fn a_page_that_is_not_what_the_op_must_produce_is_a_mismatch() {
        let Some(document) = open_fixture("long.pdf") else {
            return;
        };
        let (swapped, _) = document
            .reorder_pages(&{
                let mut order: Vec<u32> = vec![2, 1];
                order.extend(3..=120);
                order
            })
            .unwrap();
        let identity: Vec<PagePlan> = (1..=120)
            .map(|source| PagePlan::Source {
                source,
                turns: 0,
                crop: None,
            })
            .collect();
        let (checked, mismatches) = check_pages(&document, &swapped, &identity).unwrap();
        assert_eq!(checked, 120);
        assert_eq!(
            mismatches
                .iter()
                .map(|mismatch| (mismatch.output_page, mismatch.text_as_expected))
                .collect::<Vec<_>>(),
            [(1, false), (2, false)]
        );
        // A half turn keeps the size, so only the rotation can differ.
        let mut turned = identity.clone();
        turned[6] = PagePlan::Source {
            source: 7,
            turns: 2,
            crop: None,
        };
        turned[7] = PagePlan::Blank {
            size: [300.0, 400.0],
        };
        // A crop the page does not carry: only the size can differ.
        turned[8] = PagePlan::Source {
            source: 9,
            turns: 0,
            crop: Some([0.0, 0.0, 100.0, 100.0]),
        };
        let (_, mismatches) = check_pages(&document, &document, &turned).unwrap();
        assert_eq!(mismatches.len(), 3, "{mismatches:?}");
        assert_eq!(mismatches[2].output_page, 9);
        assert_eq!(mismatches[2].expected_size_points, [100.0, 100.0]);
        assert_eq!(mismatches[2].found_size_points, [300.0, 400.0]);
        assert_eq!(
            mismatches[2].expected_rotation_degrees,
            mismatches[2].found_rotation_degrees
        );
        assert!(mismatches[2].text_as_expected);
        assert_eq!(mismatches[0].output_page, 7);
        assert_eq!(mismatches[0].expected_rotation_degrees, 180);
        assert_eq!(mismatches[0].found_rotation_degrees, 0);
        assert_eq!(
            mismatches[0].expected_size_points,
            mismatches[0].found_size_points
        );
        assert!(mismatches[0].text_as_expected);
        assert_eq!(mismatches[1].output_page, 8);
        assert_eq!(mismatches[1].source_page, None);
        assert!(!mismatches[1].text_as_expected);
        let error = check_pages(&document, &document, &identity[..119]).unwrap_err();
        assert!(error.message.contains("120 page(s)"), "{error}");
    }

    /// The page check on a real, dense form: turning every page of the IRS
    /// W-9 by 90, 180 or 270 degrees passes its receipt and verifies. At 90
    /// and 180 degrees PDFium inserts its layout spaces elsewhere, and at 180
    /// it reads a line-end hyphen marker (U+0002) as '-', so a comparison of
    /// words failed pages the turn left intact (see `pdfium::drawn_chars`).
    #[test]
    fn turning_the_real_w9_passes_its_page_check_at_every_angle() {
        let Some((bytes, document)) = crate::corpus::open_fw9() else {
            return;
        };
        for degrees in [90, 180, 270] {
            let edits = vec![PdfOperation::Rotate {
                degrees,
                pages: None,
            }];
            let (output, receipt) = apply(&document, edits.clone());
            let PdfOperationOutcome::Rotate(report) = &receipt.steps[0] else {
                panic!("a rotate step");
            };
            assert_eq!(report.pages_checked, 6);
            assert!(
                report.mismatches.is_empty(),
                "{degrees}: {:?}",
                report.mismatches
            );
            assert!(
                receipt.verification.passed,
                "{degrees}: {:#?}",
                receipt.verification
            );
            let verified = crate::verify_transaction(
                &bytes,
                &PdfTransaction {
                    base_revision: Some(document.revision().unwrap().clone()),
                    actor: None,
                    edits,
                },
                &output.bytes().unwrap(),
            )
            .unwrap();
            assert_eq!(
                verified.status,
                crate::PdfVerificationStatus::Passed,
                "{degrees}: {verified:#?}"
            );
        }
    }

    /// A file of `pages` pages that all draw one shared image of
    /// `image_bytes` incompressible bytes.
    fn shared_image_pdf(pages: usize, image_bytes: usize) -> Vec<u8> {
        let mut seed: u32 = 0x9E37_79B9;
        let hex: String = (0..image_bytes)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                format!("{:02X}", seed >> 24)
            })
            .collect();
        let side = (image_bytes as f64).sqrt() as usize;
        assert_eq!(side * side, image_bytes, "a square image");
        let kids = (0..pages)
            .map(|page| format!("{} 0 R", 4 + 2 * page))
            .collect::<Vec<_>>()
            .join(" ");
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
            format!(
                "<< /Type /XObject /Subtype /Image /Width {side} /Height {side} /ColorSpace \
                 /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length {} \
                 >>\nstream\n{hex}>\nendstream",
                hex.len() + 1
            ),
        ];
        for page in 0..pages {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /XObject \
                 << /Im 3 0 R >> >> /Contents {} 0 R >>",
                5 + 2 * page
            ));
            objects.push(crate::testing::stream("q 200 0 0 200 50 50 cm /Im Do Q"));
        }
        crate::testing::assemble_pdf(&objects)
    }

    /// Merging or assembling copies what the picked pages share once per
    /// input, not once per page: a 20-page file whose pages all draw one
    /// 40,000-byte image stays about its own size, repeated pages included.
    /// One copy per page grew it 19x (measured 2026-09-30).
    #[test]
    fn merge_and_assemble_copy_shared_resources_once() {
        let source = shared_image_pdf(20, 40_000);
        let Some(document) =
            crate::testing::pdfium_or_skip(PdfDocument::open(source.clone()), "shared image")
        else {
            return;
        };
        let (merged, _) = PdfDocument::merge(&[&document]).unwrap();
        let (picked, _) = PdfDocument::assemble(&[PdfPagePick {
            document: &document,
            pages: Some(&[20, 1, 20, 7]),
        }])
        .unwrap();
        assert_eq!((merged.page_count(), picked.page_count()), (20, 4));
        for (what, output) in [("merge", &merged), ("assemble", &picked)] {
            let size = output.bytes().unwrap().len();
            assert!(
                size as f64 <= source.len() as f64 * 1.2,
                "{what}: {size} bytes from a {}-byte source",
                source.len()
            );
        }
    }

    /// Reordering keeps the catalog: the internal link on page 1 still
    /// targets its page, now page 1 of the output as the link's own page
    /// became page 2, and the receipt's preservation (which follows internal
    /// targets through the page map) passes. Page labels stay by position,
    /// as the receipt's note says.
    #[test]
    fn an_internal_link_follows_its_page_through_a_reorder() {
        let Some(document) = open_fixture("linked-annotated.pdf") else {
            return;
        };
        let before = document.page_content(1).unwrap().links;
        assert_eq!(
            before[1].target,
            PdfLinkTarget::InternalPage { page_number: 2 }
        );
        let (output, receipt) = apply(
            &document,
            vec![PdfOperation::ReorderPages { order: vec![2, 1] }],
        );
        assert!(receipt.verification.passed, "{:#?}", receipt);
        assert_eq!(receipt.preservation.untouched_pages, [1, 2]);
        let after = output.page_content(2).unwrap().links;
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[0].target, before[0].target);
        assert_eq!(
            after[1].target,
            PdfLinkTarget::InternalPage { page_number: 1 }
        );
        assert!(output
            .text_layer(1)
            .unwrap()
            .text
            .contains("Second page needle"));
        // The rotated page keeps its /Rotate where it moved.
        assert_eq!(output.pages().unwrap()[0].intrinsic_rotation_degrees, 90.0);
        // Its label does not: labels are numbered by position.
        let labels = |document: &PdfDocument| -> Vec<String> {
            document
                .pages()
                .unwrap()
                .into_iter()
                .map(|page| page.label)
                .collect()
        };
        assert_eq!(labels(&document), ["i", "7"]);
        assert_eq!(labels(&output), ["i", "7"]);
        let PdfOperationOutcome::ReorderPages(report) = &receipt.steps[0] else {
            panic!("a reorder step");
        };
        assert!(
            report.note.contains("Page labels do not"),
            "{}",
            report.note
        );
        // Deleting the target page leaves a link that resolves to no page,
        // which preservation expects; the /Link annotation itself stays.
        let (output, receipt) = apply(
            &document,
            vec![PdfOperation::DeletePages { pages: vec![2] }],
        );
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(output.page_content(1).unwrap().links.len(), 1);
        assert_eq!(
            output
                .annotations()
                .unwrap()
                .iter()
                .filter(|annotation| annotation.kind == crate::AnnotationKind::Link)
                .count(),
            2
        );
    }

    /// Deleting a page keeps the fields on the others with their values;
    /// deleting the page a field's widget is on drops it from the listing
    /// while the AcroForm's /Fields keeps an orphaned entry (the stated
    /// limit). The deleted page's own content stream is not written.
    #[test]
    fn deleting_pages_keeps_other_fields_and_drops_the_deleted_page() {
        let Some(form) = open_fixture("filled-form.pdf") else {
            return;
        };
        let fields = |document: &PdfDocument| {
            document
                .form_fields()
                .unwrap()
                .into_iter()
                .map(|field| (field.name, field.page, field.value))
                .collect::<Vec<_>>()
        };
        let original = fields(&form);
        assert_eq!(
            original,
            [("Name".to_string(), 1, Some("Fixture Person".to_string()))]
        );
        let insert = PdfOperation::InsertBlankPages {
            after: 0,
            count: 1,
            width_points: None,
            height_points: None,
        };
        let (padded, receipt) = apply(&form, vec![insert.clone()]);
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(fields(&padded)[0].1, 2, "the field's page moved");
        let (unpadded, receipt) =
            apply(&padded, vec![PdfOperation::DeletePages { pages: vec![1] }]);
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(fields(&unpadded), original);
        // In one transaction too.
        let (same, receipt) = apply(
            &form,
            vec![insert, PdfOperation::DeletePages { pages: vec![1] }],
        );
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(fields(&same), original);

        let (orphaned, receipt) =
            apply(&padded, vec![PdfOperation::DeletePages { pages: vec![2] }]);
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert!(fields(&orphaned).is_empty());
        let bytes = orphaned.bytes().unwrap();
        let has = |needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
        assert!(has(b"/Fields"), "the orphaned /Fields entry stays");

        let Some(long) = open_fixture("long.pdf") else {
            return;
        };
        assert!(fixture("long.pdf")
            .windows(8)
            .any(|window| window == b"page 002"));
        let (deleted, _) = long.delete_pages(&[2]).unwrap();
        let bytes = deleted.bytes().unwrap();
        assert!(
            in_file(&bytes, b"page 003"),
            "the control: a kept page's text"
        );
        assert!(
            !in_file(&bytes, b"page 002"),
            "the deleted page's content stream was written"
        );
    }

    /// Crop sets the visible area only: the page renders at the rect's
    /// aspect, its text is still extracted and still in the bytes, and the
    /// report counts the hidden characters and says nothing was removed.
    #[test]
    fn a_crop_hides_what_lies_outside_and_removes_nothing() {
        let Some(document) = open_fixture("long.pdf") else {
            return;
        };
        let spans = document.text_layer(1).unwrap().spans;
        let lowest = spans
            .iter()
            .map(|span| span.span.bbox[1])
            .fold(f32::INFINITY, f32::min);
        // The page below its only line of text.
        let rect = [0.0, 0.0, 300.0, lowest - 5.0];
        let (cropped, report) = document.crop(rect, Some(&[1])).unwrap();
        assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
        assert!(!report.content_removal_performed);
        assert!(report.note.contains("removes nothing"), "{}", report.note);
        let hidden: usize = long_page(1)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .count();
        assert_eq!(report.text_outside_crop_retained, hidden);
        let page = &cropped.pages().unwrap()[0];
        assert_eq!(
            (page.width_points, page.height_points),
            (rect[2] - rect[0], rect[3] - rect[1])
        );
        let (width, height) = png_size(&cropped.render_page(1, 600).unwrap());
        let aspect = (rect[2] - rect[0]) / (rect[3] - rect[1]);
        assert!(
            (width as f32 / height as f32 - aspect).abs() < 0.01,
            "{width}x{height} against {aspect}"
        );
        assert_eq!(texts(&cropped, &[1]), [long_page(1)]);
        assert!(in_file(&cropped.bytes().unwrap(), b"page 001"));
        // Page 2 is not cropped.
        assert_eq!(
            cropped.pages().unwrap()[1].height_points,
            document.pages().unwrap()[1].height_points
        );
        // Through a transaction the page is touched, the rest untouched.
        let (_, receipt) = apply(
            &document,
            vec![PdfOperation::Crop {
                pages: Some(vec![1]),
                rect,
            }],
        );
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(
            receipt.preservation.untouched_pages,
            (2..=120).collect::<Vec<_>>()
        );
        let PdfOperationOutcome::Crop(report) = &receipt.steps[0] else {
            panic!("a crop step");
        };
        assert_eq!(report.text_outside_crop_retained, hidden);

        for (bad, named) in [
            ([0.0, 0.0, 301.0, 400.0], "MediaBox"),
            ([10.0, 10.0, 10.5, 200.0], "at least 1 point"),
            ([f32::NAN, 0.0, 100.0, 100.0], "at least 1 point"),
        ] {
            let error = document.crop(bad, None).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(error.message.contains(named), "{error}");
        }
    }

    /// Every page op refuses a request it cannot honour exactly, before
    /// anything is written, naming why.
    #[test]
    fn page_ops_refuse_what_they_cannot_do_exactly() {
        let Some(document) = open_fixture("outline-metadata.pdf") else {
            return;
        };
        let cases: Vec<(Result<PdfDocument, PdfError>, PdfErrorKind, &str)> = vec![
            (
                document.delete_pages(&[1, 2, 3]).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "all 3 page(s)",
            ),
            (
                document.delete_pages(&[]).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "at least one page",
            ),
            (
                document.delete_pages(&[4]).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "page 4 is out of range",
            ),
            (
                document.delete_pages(&[2, 2]).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "listed twice",
            ),
            (
                document.reorder_pages(&[2, 1]).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "names 2 of 3",
            ),
            (
                document.reorder_pages(&[1, 1, 2]).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "listed twice",
            ),
            (
                document.rotate(90, Some(&[0])).map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "page 0 is out of range",
            ),
            (
                document
                    .insert_blank_pages(1, 0, None, None)
                    .map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "at least 1",
            ),
            (
                document
                    .insert_blank_pages(4, 1, None, None)
                    .map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "past the last page",
            ),
            (
                document
                    .insert_blank_pages(1, 1, Some(2.0), None)
                    .map(|(out, _)| out),
                PdfErrorKind::InvalidRequest,
                "width_points 2",
            ),
            (
                document
                    .insert_blank_pages(
                        1,
                        PdfLimits::CURRENT.max_inserted_pages as u32 + 1,
                        None,
                        None,
                    )
                    .map(|(out, _)| out),
                PdfErrorKind::LimitExceeded,
                "limits.max_inserted_pages",
            ),
        ];
        for (result, kind, named) in cases {
            let error = result.unwrap_err();
            assert_eq!(error.kind, kind, "{error}");
            assert!(error.message.contains(named), "{named}: {error}");
        }
        let (at_limit, _) = document
            .insert_blank_pages(3, PdfLimits::CURRENT.max_inserted_pages as u32, None, None)
            .unwrap();
        assert_eq!(
            at_limit.page_count(),
            3 + PdfLimits::CURRENT.max_inserted_pages
        );
    }

    /// Moving pages inside one document keeps the outline on them; copying
    /// pages into a new one (merge, assemble) drops the outline, the
    /// AcroForm and `/Info`, and the report counts each drop as measured.
    #[test]
    fn assemble_reports_the_forms_outline_and_info_it_drops() {
        let (Some(outline), Some(form), Some(long)) = (
            open_fixture("outline-metadata.pdf"),
            open_fixture("filled-form.pdf"),
            open_fixture("long.pdf"),
        ) else {
            return;
        };
        let (merged, report) = PdfDocument::merge(&[&outline, &form]).unwrap();
        assert_eq!(merged.page_count(), 4);
        assert_eq!(report.inputs, 2);
        assert_eq!(
            (
                report.census.form_fields_before,
                report.census.form_fields_after
            ),
            (1, 0)
        );
        assert_eq!(
            (
                report.census.outline_items_before,
                report.census.outline_items_after
            ),
            (4, 0)
        );
        assert!(!report.info_matches_first_input);
        assert!(
            report.note.contains("no longer form fields"),
            "{}",
            report.note
        );
        // The widget came along as an annotation, with no field behind it.
        assert!(merged
            .annotations()
            .unwrap()
            .iter()
            .any(|annotation| annotation.page == 4
                && annotation.kind == crate::AnnotationKind::Widget));

        let (picked, report) = PdfDocument::assemble(&[
            PdfPagePick {
                document: &long,
                pages: Some(&[3, 1, 3]),
            },
            PdfPagePick {
                document: &form,
                pages: None,
            },
        ])
        .unwrap();
        assert_eq!(report.page_count, 4);
        assert_eq!(texts(&picked, &[1, 2, 3]), [3, 1, 3].map(long_page));
        assert_eq!(texts(&picked, &[4]), texts(&form, &[1]));
        assert_eq!(
            (
                report.census.form_fields_before,
                report.census.form_fields_after
            ),
            (1, 0)
        );
        let error = PdfDocument::assemble(&[PdfPagePick {
            document: &long,
            pages: Some(&[121]),
        }])
        .unwrap_err();
        assert!(
            error.message.contains("page 121 is out of range"),
            "{error}"
        );

        // Within one document the outline follows: reorder keeps it.
        let (reordered, receipt) = apply(
            &outline,
            vec![PdfOperation::ReorderPages {
                order: vec![3, 1, 2],
            }],
        );
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        let pages: Vec<_> = reordered
            .outline(10)
            .items
            .iter()
            .map(|item| item.page_number)
            .collect();
        assert_eq!(pages, [Some(2), Some(3), Some(1), None]);
        assert_eq!(reordered.metadata(), outline.metadata());
    }

    /// Copying pages into a new document drops the `/PageLabels` tree and,
    /// unless the target page was copied first, a link's `/Dest` (F1–F3 in
    /// docs/compatibility.md). The census counts both on the inputs and on
    /// the output, so no drop goes unreported. `linked-annotated.pdf` has
    /// two pages labelled "i" and "7", and page 1 links to page 2 beside an
    /// external link.
    #[test]
    fn split_and_assemble_count_the_links_and_labels_they_drop() {
        let Some(linked) = open_fixture("linked-annotated.pdf") else {
            return;
        };
        let internal_links = |document: &PdfDocument, page: usize| {
            document
                .page_content(page)
                .unwrap()
                .links
                .iter()
                .filter(|link| matches!(link.target, PdfLinkTarget::InternalPage { .. }))
                .count()
        };
        let labels = |document: &PdfDocument| -> Vec<String> {
            document
                .pages()
                .unwrap()
                .into_iter()
                .map(|page| page.label)
                .collect()
        };
        assert_eq!(internal_links(&linked, 1), 1);
        assert_eq!(labels(&linked), ["i", "7"]);

        let (parts, report) = linked.split().unwrap();
        assert_eq!(report.parts, 2);
        assert_eq!(
            (
                report.census.internal_links_before,
                report.census.internal_links_after
            ),
            (1, 0)
        );
        assert_eq!(
            (
                report.census.custom_page_labels_before,
                report.census.custom_page_labels_after
            ),
            (2, 0)
        );
        assert_eq!(internal_links(&parts[0], 1), 0);
        assert_eq!(labels(&parts[0]), ["1"]);
        assert!(
            report.note.contains("internal link destinations"),
            "{}",
            report.note
        );

        // Merging whole documents puts the target page in the output, and
        // the copied link still has no destination (F1).
        let (merged, report) = PdfDocument::merge(&[&linked, &linked]).unwrap();
        assert_eq!(
            (
                report.census.internal_links_before,
                report.census.internal_links_after
            ),
            (2, 0)
        );
        assert_eq!(
            (
                report.census.custom_page_labels_before,
                report.census.custom_page_labels_after
            ),
            (4, 0)
        );
        assert_eq!(internal_links(&merged, 1) + internal_links(&merged, 3), 0);
        assert_eq!(labels(&merged), ["1", "2", "3", "4"]);
        assert!(
            report.note.contains("keeps its destination only when"),
            "{}",
            report.note
        );

        // Picking the linking page without its target (F2) counts the same
        // way; the pick's own label is the one counted.
        // Picking the linking page without its target (F2) drops the
        // destination; the pick's own labels are the ones counted.
        let (_, report) = PdfDocument::assemble(&[PdfPagePick {
            document: &linked,
            pages: Some(&[1]),
        }])
        .unwrap();
        assert_eq!(
            (
                report.census.internal_links_before,
                report.census.internal_links_after
            ),
            (1, 0)
        );
        assert_eq!(
            (
                report.census.custom_page_labels_before,
                report.census.custom_page_labels_after
            ),
            (1, 0)
        );

        // Copy order decides: with the target page copied first, PDFium's
        // import keeps the destination and points it at the target's new
        // position. The census reports what survived, whichever way.
        let (picked, report) = PdfDocument::assemble(&[PdfPagePick {
            document: &linked,
            pages: Some(&[2, 1]),
        }])
        .unwrap();
        assert_eq!(
            (
                report.census.internal_links_before,
                report.census.internal_links_after
            ),
            (1, 1)
        );
        assert_eq!(
            (
                report.census.custom_page_labels_before,
                report.census.custom_page_labels_after
            ),
            (2, 0)
        );
        assert!(picked
            .page_content(2)
            .unwrap()
            .links
            .iter()
            .any(|link| link.target == PdfLinkTarget::InternalPage { page_number: 1 }));

        // The wire is flat: one copy of each count beside the report's own
        // fields, in snake_case.
        let wire = serde_json::to_value(&report).unwrap();
        assert!(wire.get("census").is_none(), "{wire}");
        assert_eq!(wire["internal_links_after"], 1, "{wire}");
        assert_eq!(wire["custom_page_labels_before"], 2, "{wire}");
        assert_eq!(wire["inputs"], 1, "{wire}");
    }
}
