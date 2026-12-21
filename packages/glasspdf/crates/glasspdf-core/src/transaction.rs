//! Typed, revision-guarded transactions and their receipts.
//!
//! One transaction is several writes applied in order to one base revision,
//! yielding one output revision and one receipt. It is the seed of the
//! canonical `apply_pdf_edits` tool: an agent composes edits against the
//! revision it inspected, and a document that has moved since is refused
//! rather than written over. Nothing is emitted for a transaction that
//! fails partway — the intermediate documents are dropped and the caller
//! keeps the base — so a receipt always describes a whole transaction.
//!
//! Inverse and replay, honestly: a content-stream draw has no operation-
//! level inverse, so the inverse of any transaction is its base revision,
//! which the receipt names and a host that kept the bytes can return to
//! (`PdfEditSession` keeps them for undo and redo). Replay is semantic —
//! the same transaction on the same base yields the same pages, text and
//! field values — and whether the bytes match too is measured by a test
//! rather than promised, because PDFium stamps modification dates into
//! filled fields, and every annotation carries a fresh `/NM` uuid, a
//! `/CreationDate` and an `/M` stamp. `verify_transaction` replays on
//! exactly that basis.
//!
//! Every op declares the pages it may touch and where it moves pages
//! (`touched_pages`, `page_map`), exhaustively, so the receipt's
//! preservation check covers the rest, at the numbers they moved to, and a
//! new op cannot skip declaring.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::hooks::check_cancelled;
use super::preservation::{preservation_report, PdfPreservationReport};
use super::write::{
    annotation_label, AnnotateReport, AnnotationKind, AnnotationOp, AnnotationRef,
    AnnotationUpdate, AnnotationVisibility, CropReport, FieldValue, FillReport, FlattenReport,
    OverlayOp, OverlayReport, PageMismatch, PageOpsReport, RedactOp, RedactReport,
    RemoveAnnotationsReport, RotateReport, StampImageOp, StampImageReport, UpdateAnnotationsReport,
    WatermarkOp, WatermarkReport,
};
use super::{PdfDocument, PdfError, PdfErrorKind, PdfLimits, PdfProgress, PdfRevision};

/// One write. The variants are exactly the writes the handle offers, with
/// the same payloads, so a transaction adds sequencing and a guard and no
/// second vocabulary. An unknown field is refused, never ignored:
/// `{op:'rotate', degrees:90, page:[2]}` must not rotate every page.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(description = "One edit, tagged by op. An unknown field is refused, never ignored.")
)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PdfOperation {
    Overlay {
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        operations: Vec<OverlayOp>,
    },
    FillForm {
        fields: BTreeMap<String, FieldValue>,
    },
    /// Turn `pages` (every page when absent) clockwise by `degrees`, a
    /// multiple of 90.
    Rotate {
        degrees: i64,
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(inner(range(min = 1))))]
        pages: Option<Vec<u32>>,
    },
    Annotate {
        annotations: Vec<AnnotationOp>,
    },
    RemoveAnnotations {
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        targets: Vec<AnnotationRef>,
    },
    UpdateAnnotations {
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        updates: Vec<AnnotationUpdate>,
    },
    /// Delete these pages; at least one page must remain. To extract pages,
    /// delete the rest: forms, outline and links to kept pages survive.
    DeletePages {
        #[cfg_attr(feature = "schema", schemars(length(min = 1), inner(range(min = 1))))]
        pages: Vec<u32>,
    },
    /// `order[k]` is the page that becomes page `k + 1`: every page number
    /// exactly once. Links, outline and fields follow their pages.
    ReorderPages {
        #[cfg_attr(feature = "schema", schemars(length(min = 1), inner(range(min = 1))))]
        order: Vec<u32>,
    },
    /// Insert `count` blank pages after page `after` (0: before page 1),
    /// sized like page `after` (page 1 for 0) unless a side is given.
    InsertBlankPages {
        after: u32,
        #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
        count: u32,
        #[serde(default)]
        width_points: Option<f32>,
        #[serde(default)]
        height_points: Option<f32>,
    },
    /// Set the visible area of `pages` (every page when absent) to `rect`,
    /// `[left, bottom, right, top]` in PDF points inside the MediaBox.
    /// Hides, never removes: text outside stays in the file.
    Crop {
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(inner(range(min = 1))))]
        pages: Option<Vec<u32>>,
        rect: [f32; 4],
    },
    /// Bake the form fields and annotations of `pages` (every page when
    /// absent) into page content. Values stop being editable, links stop
    /// working, and pop-ups, hidden and non-printing annotations go undrawn.
    Flatten {
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(inner(range(min = 1))))]
        pages: Option<Vec<u32>>,
    },
    Watermark(WatermarkOp),
    StampImage(StampImageOp),
    /// Remove what lies under areas and prove it; must be the last edit, so
    /// its checks describe the transaction's output.
    Redact(RedactOp),
}

/// Which write a [`PdfOperation`] is, without its payload: what an event
/// names and what the representative-edit set is keyed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PdfOperationKind {
    Overlay,
    FillForm,
    Rotate,
    Annotate,
    RemoveAnnotations,
    UpdateAnnotations,
    DeletePages,
    ReorderPages,
    InsertBlankPages,
    Crop,
    Flatten,
    Watermark,
    StampImage,
    Redact,
}

/// The pages of one document an edit may change, in its own page numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PdfPageScope {
    All,
    Pages(BTreeSet<u32>),
}

impl PdfPageScope {
    fn contains(&self, page: u32) -> bool {
        match self {
            Self::All => true,
            Self::Pages(pages) => pages.contains(&page),
        }
    }
}

impl PdfOperation {
    pub fn kind(&self) -> PdfOperationKind {
        match self {
            Self::Overlay { .. } => PdfOperationKind::Overlay,
            Self::FillForm { .. } => PdfOperationKind::FillForm,
            Self::Rotate { .. } => PdfOperationKind::Rotate,
            Self::Annotate { .. } => PdfOperationKind::Annotate,
            Self::RemoveAnnotations { .. } => PdfOperationKind::RemoveAnnotations,
            Self::UpdateAnnotations { .. } => PdfOperationKind::UpdateAnnotations,
            Self::DeletePages { .. } => PdfOperationKind::DeletePages,
            Self::ReorderPages { .. } => PdfOperationKind::ReorderPages,
            Self::InsertBlankPages { .. } => PdfOperationKind::InsertBlankPages,
            Self::Crop { .. } => PdfOperationKind::Crop,
            Self::Flatten { .. } => PdfOperationKind::Flatten,
            Self::Watermark(_) => PdfOperationKind::Watermark,
            Self::StampImage(_) => PdfOperationKind::StampImage,
            Self::Redact(_) => PdfOperationKind::Redact,
        }
    }

    /// The annotations this edit addresses, when it edits existing ones.
    fn targets(&self) -> Vec<&AnnotationRef> {
        match self {
            Self::RemoveAnnotations { targets } => targets.iter().collect(),
            Self::UpdateAnnotations { updates } => {
                updates.iter().map(|update| &update.target).collect()
            }
            Self::Overlay { .. }
            | Self::FillForm { .. }
            | Self::Rotate { .. }
            | Self::Annotate { .. }
            | Self::DeletePages { .. }
            | Self::ReorderPages { .. }
            | Self::InsertBlankPages { .. }
            | Self::Crop { .. }
            | Self::Flatten { .. }
            | Self::Watermark(_)
            | Self::StampImage(_)
            | Self::Redact(_) => Vec::new(),
        }
    }

    /// Whether this edit moves existing `/Annots` entries, or the pages
    /// they are on, so that a later `{page, index}` target would name a
    /// different annotation. Appending (annotate) moves none. Exhaustive so
    /// an op that deletes or reorders annotations or pages must say so here.
    fn shifts_annotation_positions(&self) -> bool {
        match self {
            Self::RemoveAnnotations { .. }
            | Self::DeletePages { .. }
            | Self::ReorderPages { .. }
            | Self::InsertBlankPages { .. }
            | Self::Flatten { .. }
            | Self::Redact(_) => true,
            Self::Overlay { .. }
            | Self::FillForm { .. }
            | Self::Rotate { .. }
            | Self::Annotate { .. }
            | Self::UpdateAnnotations { .. }
            | Self::Crop { .. }
            | Self::Watermark(_)
            | Self::StampImage(_) => false,
        }
    }

    /// Whether this edit moves, removes or adds pages, so a page number
    /// before it can name another page after it.
    pub(crate) fn moves_pages(&self) -> bool {
        match self {
            Self::DeletePages { .. }
            | Self::ReorderPages { .. }
            | Self::InsertBlankPages { .. } => true,
            Self::Overlay { .. }
            | Self::FillForm { .. }
            | Self::Rotate { .. }
            | Self::Annotate { .. }
            | Self::RemoveAnnotations { .. }
            | Self::UpdateAnnotations { .. }
            | Self::Crop { .. }
            | Self::Flatten { .. }
            | Self::Watermark(_)
            | Self::StampImage(_)
            | Self::Redact(_) => false,
        }
    }

    /// The pages of `source` this edit may change. Every other page must
    /// come out of it semantically unchanged, which the receipt's
    /// [`PdfPreservationReport`] checks. Exhaustive on purpose: a new op
    /// cannot compile without declaring its reach. A fill reaches the pages
    /// that carry a widget of a field it names; a removal or an update, the
    /// pages its targets are on (an id matching none reaches nothing here,
    /// and the edit itself refuses it). Deleting reaches the deleted pages;
    /// reordering and inserting blank pages change no page, only where
    /// pages are, which `page_map` declares.
    pub(crate) fn touched_pages(&self, source: &PdfDocument) -> Result<PdfPageScope, PdfError> {
        Ok(match self {
            Self::Overlay { operations } => PdfPageScope::Pages(
                operations
                    .iter()
                    .map(|op| match op {
                        OverlayOp::Text(text) => text.page,
                        OverlayOp::Rect(rect) => rect.page,
                    })
                    .collect(),
            ),
            Self::FillForm { fields } => PdfPageScope::Pages(
                source
                    .form_fields()?
                    .into_iter()
                    .filter(|field| fields.contains_key(&field.name))
                    .map(|field| field.page)
                    .collect(),
            ),
            Self::Rotate { pages: None, .. }
            | Self::Crop { pages: None, .. }
            | Self::Flatten { pages: None }
            | Self::Watermark(WatermarkOp { pages: None, .. }) => PdfPageScope::All,
            Self::Rotate {
                pages: Some(pages), ..
            }
            | Self::Crop {
                pages: Some(pages), ..
            }
            | Self::Flatten { pages: Some(pages) }
            | Self::Watermark(WatermarkOp {
                pages: Some(pages), ..
            })
            | Self::DeletePages { pages } => PdfPageScope::Pages(pages.iter().copied().collect()),
            Self::StampImage(stamp) => PdfPageScope::Pages(BTreeSet::from([stamp.page])),
            Self::Redact(redact) => {
                PdfPageScope::Pages(redact.areas.iter().map(|area| area.page).collect())
            }
            Self::ReorderPages { .. } | Self::InsertBlankPages { .. } => {
                PdfPageScope::Pages(BTreeSet::new())
            }
            Self::Annotate { annotations } => {
                PdfPageScope::Pages(annotations.iter().map(AnnotationOp::page).collect())
            }
            Self::RemoveAnnotations { .. } | Self::UpdateAnnotations { .. } => {
                let listing = source.annotations()?;
                PdfPageScope::Pages(
                    self.targets()
                        .into_iter()
                        .flat_map(|target| match target {
                            AnnotationRef::Position { page, .. } => vec![*page],
                            AnnotationRef::Id { id } => listing
                                .iter()
                                .filter(|info| info.id.as_deref() == Some(id.as_str()))
                                .map(|info| info.page)
                                .collect(),
                        })
                        .collect(),
                )
            }
        })
    }

    /// Where each of the source's `page_count` pages lands in this edit's
    /// output: `map[i]` is the output page number of source page `i + 1`,
    /// `None` when the edit removes it. Exhaustive, so a new op must say
    /// where it puts pages. Total on any payload: an invalid one (a page out
    /// of range, an order that is no permutation) maps what it can, and the
    /// edit itself refuses it.
    pub(crate) fn page_map(&self, page_count: usize) -> Vec<Option<u32>> {
        let pages = 1..=page_count as u32;
        match self {
            Self::Overlay { .. }
            | Self::FillForm { .. }
            | Self::Rotate { .. }
            | Self::Annotate { .. }
            | Self::RemoveAnnotations { .. }
            | Self::UpdateAnnotations { .. }
            | Self::Crop { .. }
            | Self::Flatten { .. }
            | Self::Watermark(_)
            | Self::StampImage(_)
            | Self::Redact(_) => pages.map(Some).collect(),
            Self::DeletePages { pages: deleted } => {
                let mut next = 0;
                pages
                    .map(|page| {
                        (!deleted.contains(&page)).then(|| {
                            next += 1;
                            next
                        })
                    })
                    .collect()
            }
            Self::ReorderPages { order } => {
                let mut map = vec![None; page_count];
                for (position, page) in order.iter().enumerate() {
                    if let Some(slot) = (*page as usize).checked_sub(1).and_then(|i| map.get_mut(i))
                    {
                        *slot = Some(position as u32 + 1);
                    }
                }
                map
            }
            Self::InsertBlankPages { after, count, .. } => pages
                .map(|page| Some(if page <= *after { page } else { page + count }))
                .collect(),
        }
    }
}

/// Unknown fields are refused: a misspelled guard would otherwise be
/// dropped and the transaction would run unguarded.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PdfTransaction {
    /// The revision the edits were composed against. When given, `apply`
    /// refuses any other revision; when absent, the receipt records which
    /// revision was used, so the guard can be added next time.
    /// `baseRevision` is the legacy spelling, still read.
    #[serde(default, alias = "baseRevision")]
    pub base_revision: Option<PdfRevision>,
    /// Who the edit is attributed to — an OS login name for a human edit,
    /// the agent's name for an agent run. Stamped by the host command, never
    /// trusted from the wire alone; the response carries the transaction as
    /// applied so the ledger records what ran, not what was sent.
    #[serde(default)]
    pub actor: Option<String>,
    pub edits: Vec<PdfOperation>,
}

/// What one step produced, in the order applied. Each carries its own
/// source and output revisions, so the chain is auditable step by step.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PdfOperationOutcome {
    Overlay(OverlayReport),
    FillForm(FillReport),
    Rotate(RotateReport),
    Annotate(AnnotateReport),
    RemoveAnnotations(RemoveAnnotationsReport),
    UpdateAnnotations(UpdateAnnotationsReport),
    DeletePages(PageOpsReport),
    ReorderPages(PageOpsReport),
    InsertBlankPages(PageOpsReport),
    Crop(CropReport),
    Flatten(FlattenReport),
    Watermark(WatermarkReport),
    StampImage(StampImageReport),
    /// Boxed: a redaction's report carries three checks' findings.
    Redact(Box<RedactReport>),
}

/// A verification's verdict, ordered by severity so the worse of two is
/// their `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PdfVerificationStatus {
    /// Every check ran and none flagged anything.
    Passed,
    /// Nothing failed, but at least one check could not run (the
    /// `*_unverified` lists, or a report's `checks_not_run`). Never a pass.
    Incomplete,
    /// At least one check flagged the output.
    Failed,
}

/// The checks across every step, folded to what a caller acts on. `passed`
/// is true only when every check ran and none flagged anything — a check
/// that could not run is a failure to pass, never a pass.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfVerificationSummary {
    pub overlay_texts_missing: Vec<String>,
    /// Overlay texts whose pixels did not change against the source render.
    pub overlay_texts_not_visible: Vec<String>,
    /// Overlay texts whose pixels could not be compared (off the page).
    pub overlay_texts_unverified: Vec<String>,
    pub overlay_collisions: usize,
    pub fields_not_visible: Vec<String>,
    pub fields_unverified: Vec<String>,
    /// Filled fields whose value read back from the saved file is not the
    /// one asked for (`set_as_requested` false), by name.
    pub fields_not_set: Vec<String>,
    /// Annotation ids (`/NM`) whose rectangle did not change against the
    /// source render.
    pub annotations_not_visible: Vec<String>,
    /// Annotation ids whose visibility check could not run.
    pub annotations_unverified: Vec<String>,
    /// `free_text` annotation ids whose glyphs spilled outside their rect.
    pub annotations_text_clipped: Vec<String>,
    /// Annotation ids (links excepted) whose saved bytes carry no drawable
    /// `/AP`: each created annotation without one, and each updated one that
    /// lost the one it had. pdfium regenerates one at render time, so
    /// `visible_in_render` alone cannot tell "the file carries an
    /// appearance" from "pdfium can draw it"; a strict viewer shows these
    /// blank.
    pub annotations_without_appearance: Vec<String>,
    /// Removed annotations the saved listing still carries: their id, or
    /// `page P index I (Subtype)` for one without.
    pub annotations_not_removed: Vec<String>,
    /// Updated annotations whose contents or author does not read back as
    /// given, named the same way.
    pub annotations_not_updated: Vec<String>,
    /// Pages a page op (rotate, crop, delete, reorder, insert, flatten) left
    /// other than it must: `page N (edit K)`, N in that edit's output, whose
    /// report's `mismatches` (a flatten's `pages_checked`) says what differs.
    pub pages_mismatched: Vec<String>,
    /// Watermarks the saved page's text layer does not yield: `page N`.
    pub watermarks_missing: Vec<String>,
    /// Watermarks and image stamps whose pixels did not change against the
    /// source render: `watermark on page N`, `image <asset> on page N`.
    pub stamps_not_visible: Vec<String>,
    /// Watermarks and image stamps whose visibility check could not run,
    /// named the same way.
    pub stamps_unverified: Vec<String>,
    /// Existing text a watermark hides: `page N: <text>`.
    pub text_occluded: Vec<String>,
    /// What a redaction's checks found left behind, each prefixed with its
    /// check (`extraction:`, `raw_bytes:`, `render:`): its `findings`.
    pub redaction_leaks: Vec<String>,
    /// What a redaction's checks could not check, prefixed the same way:
    /// its `not_run`. A redaction whose only entries are here is
    /// `incomplete`, never redacted-and-verified.
    pub redaction_unverified: Vec<String>,
    /// Every fill and flatten step's `warnings`, once each: what the rewrite
    /// does to an XFA form, a usage-rights signature or AppendOnly. Disclosures about
    /// a written, verified output, so they never affect `passed`.
    pub form_warnings: Vec<String>,
    /// `failed` when any list above except `form_warnings` flags something
    /// (or `overlay_collisions` is non-zero), or when the receipt's
    /// `preservation` found a page no edit touched, or a field no fill
    /// named, changed; otherwise `incomplete` when only the `*_unverified`
    /// lists are non-empty; otherwise `passed`.
    pub status: PdfVerificationStatus,
    /// Exactly `status == passed`.
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfEditReceipt {
    pub base_revision: PdfRevision,
    pub output_revision: PdfRevision,
    /// Whether the caller supplied `base_revision` and it was checked.
    pub base_revision_guarded: bool,
    pub steps: Vec<PdfOperationOutcome>,
    /// What the output kept of the pages and fields no edit touched.
    pub preservation: PdfPreservationReport,
    pub verification: PdfVerificationSummary,
}

/// One step of a transaction as it is applied, handed to
/// [`PdfDocument::apply_observed`]'s observer while the step's source is
/// still open, so a verifier can measure against it.
pub(crate) struct AppliedStep<'a> {
    pub(crate) source: &'a PdfDocument,
    pub(crate) edit: &'a PdfOperation,
    pub(crate) outcome: &'a PdfOperationOutcome,
}

/// The JSON Schema of one [`PdfOperation`], generated from the types that
/// deserialize it, so a caller composing edits (an agent's tool schema) is
/// told exactly what `apply` accepts. Subschemas are inlined: the value
/// embeds anywhere, with no `$ref` into a `definitions` table it lacks.
#[cfg(feature = "schema")]
pub fn pdf_operation_schema() -> serde_json::Value {
    let root = schemars::gen::SchemaSettings::draft07()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<PdfOperation>();
    serde_json::to_value(root.schema).expect("a JSON Schema serializes")
}

impl PdfDocument {
    /// Apply a transaction to this revision, yielding the output document
    /// and its receipt. Refuses a stale base revision and more than
    /// `limits.max_transaction_edits` edits; emits nothing on any failure.
    /// The handle's hooks are asked before each edit whether to stop and
    /// told after each one that it finished; every document a step derives
    /// carries them, so its page walks honour them too.
    ///
    /// The receipt's `preservation` compares every page no edit touched,
    /// and every field no fill named, between this document and the
    /// output; a change there fails the verification.
    pub fn apply(
        &self,
        transaction: &PdfTransaction,
    ) -> Result<(PdfDocument, PdfEditReceipt), PdfError> {
        self.apply_observed(transaction, |_| Ok(()))
    }

    /// [`apply`](Self::apply), calling `observe` after each step while that
    /// step's source is open. An observer error ends the
    /// transaction like a failing edit.
    pub(crate) fn apply_observed(
        &self,
        transaction: &PdfTransaction,
        mut observe: impl FnMut(AppliedStep<'_>) -> Result<(), PdfError>,
    ) -> Result<(PdfDocument, PdfEditReceipt), PdfError> {
        if let Some(expected) = &transaction.base_revision {
            let actual = self.revision()?;
            if expected != actual {
                return Err(PdfError::new(
                    PdfErrorKind::StaleRevision,
                    format!(
                        "transaction refused: it was composed against revision {} ({} bytes) \
                         but the document is revision {} ({} bytes). Inspect again and \
                         recompose.",
                        expected.content_hash,
                        expected.byte_size,
                        actual.content_hash,
                        actual.byte_size
                    ),
                ));
            }
        }
        if transaction.edits.is_empty() {
            return Err(PdfError::invalid("transaction has no edits"));
        }
        refuse_unsafe_positions(transaction)?;
        refuse_edits_after_redaction(transaction)?;
        let limit = PdfLimits::CURRENT.max_transaction_edits;
        let edit_count = transaction.edits.len();
        if edit_count > limit {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "transaction refused: it has {edit_count} edits; the limit \
                     (limits.max_transaction_edits) is {limit}. Nothing was written. Apply \
                     it as several transactions."
                ),
            ));
        }
        let hooks = self.hooks().clone();
        let mut current: Option<PdfDocument> = None;
        let mut steps = Vec::with_capacity(edit_count);
        // Where each of this document's pages is in the current step's
        // numbering (`None` once removed), and whether any edit touched it.
        let mut positions: Vec<Option<u32>> = (1..=self.page_count() as u32).map(Some).collect();
        let mut touched = vec![false; positions.len()];
        let mut named_fields = BTreeSet::new();
        for (index, edit) in transaction.edits.iter().enumerate() {
            check_cancelled(hooks.as_ref())?;
            let source = current.as_ref().unwrap_or(self);
            let scope = edit.touched_pages(source)?;
            for (position, touched) in positions.iter().zip(touched.iter_mut()) {
                *touched |= position.is_some_and(|page| scope.contains(page));
            }
            compose(&mut positions, &edit.page_map(source.page_count()));
            if let PdfOperation::FillForm { fields } = edit {
                named_fields.extend(fields.keys().cloned());
            }
            // Each step's failure keeps its kind; only the message says
            // which edit it was.
            let step = |error: PdfError| {
                error.context(format_args!(
                    "edit {} of {}",
                    index + 1,
                    transaction.edits.len()
                ))
            };
            let (next, outcome) = match edit {
                PdfOperation::Overlay { operations } => {
                    let (next, report) = source.overlay(operations).map_err(step)?;
                    (next, PdfOperationOutcome::Overlay(report))
                }
                PdfOperation::FillForm { fields } => {
                    let (next, report) = source.fill_form(fields).map_err(step)?;
                    (next, PdfOperationOutcome::FillForm(report))
                }
                PdfOperation::Rotate { degrees, pages } => {
                    let (next, report) = source.rotate(*degrees, pages.as_deref()).map_err(step)?;
                    (next, PdfOperationOutcome::Rotate(report))
                }
                PdfOperation::Annotate { annotations } => {
                    let (next, report) = source.annotate(annotations).map_err(step)?;
                    (next, PdfOperationOutcome::Annotate(report))
                }
                PdfOperation::RemoveAnnotations { targets } => {
                    let (next, report) = source.remove_annotations(targets).map_err(step)?;
                    (next, PdfOperationOutcome::RemoveAnnotations(report))
                }
                PdfOperation::UpdateAnnotations { updates } => {
                    let (next, report) = source.update_annotations(updates).map_err(step)?;
                    (next, PdfOperationOutcome::UpdateAnnotations(report))
                }
                PdfOperation::DeletePages { pages } => {
                    let (next, report) = source.delete_pages(pages).map_err(step)?;
                    (next, PdfOperationOutcome::DeletePages(report))
                }
                PdfOperation::ReorderPages { order } => {
                    let (next, report) = source.reorder_pages(order).map_err(step)?;
                    (next, PdfOperationOutcome::ReorderPages(report))
                }
                PdfOperation::InsertBlankPages {
                    after,
                    count,
                    width_points,
                    height_points,
                } => {
                    let (next, report) = source
                        .insert_blank_pages(*after, *count, *width_points, *height_points)
                        .map_err(step)?;
                    (next, PdfOperationOutcome::InsertBlankPages(report))
                }
                PdfOperation::Crop { pages, rect } => {
                    let (next, report) = source.crop(*rect, pages.as_deref()).map_err(step)?;
                    (next, PdfOperationOutcome::Crop(report))
                }
                PdfOperation::Flatten { pages } => {
                    let (next, report) = source.flatten(pages.as_deref()).map_err(step)?;
                    (next, PdfOperationOutcome::Flatten(report))
                }
                PdfOperation::Watermark(watermark) => {
                    let (next, report) = source.watermark(watermark).map_err(step)?;
                    (next, PdfOperationOutcome::Watermark(report))
                }
                PdfOperation::StampImage(stamp) => {
                    let (next, report) = source.stamp_image(stamp).map_err(step)?;
                    (next, PdfOperationOutcome::StampImage(report))
                }
                PdfOperation::Redact(redact) => {
                    let (next, report) = source.redact(redact).map_err(step)?;
                    (next, PdfOperationOutcome::Redact(Box::new(report)))
                }
            };
            // A flattened field is gone by design; preservation compares
            // only the fields no edit set or removed.
            if let PdfOperationOutcome::Flatten(report) = &outcome {
                named_fields.extend(report.fields_flattened.iter().cloned());
            }
            observe(AppliedStep {
                source,
                edit,
                outcome: &outcome,
            })
            .map_err(step)?;
            steps.push(outcome);
            current = Some(next);
            hooks.progress(PdfProgress::Edit {
                edit_number: index + 1,
                edit_count,
            });
        }
        let output = current.expect("at least one edit produced a document");
        let untouched: Vec<(u32, u32)> = positions
            .iter()
            .zip(&touched)
            .enumerate()
            .filter_map(|(index, (position, touched))| {
                position
                    .filter(|_| !touched)
                    .map(|position| (index as u32 + 1, position))
            })
            .collect();
        let preservation =
            preservation_report(self, &output, &untouched, &named_fields, &positions)?;
        let verification = summarize(&steps, &preservation);
        let receipt = PdfEditReceipt {
            base_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            base_revision_guarded: transaction.base_revision.is_some(),
            steps,
            preservation,
            verification,
        };
        Ok((output, receipt))
    }
}

/// Carry `positions` (where each base page is before an edit, `None` once
/// removed) through the edit's page `map`, so they say where each base page
/// is after it.
pub(crate) fn compose(positions: &mut [Option<u32>], map: &[Option<u32>]) {
    for position in positions.iter_mut() {
        *position = position.and_then(|page| map.get(page as usize - 1).copied().flatten());
    }
}

/// A redaction's checks run on its own output, so they describe the
/// transaction's output only when nothing comes after it: a later edit
/// could draw a removed text back, or cover what a check measured.
fn refuse_edits_after_redaction(transaction: &PdfTransaction) -> Result<(), PdfError> {
    let last = transaction.edits.len();
    match transaction
        .edits
        .iter()
        .position(|edit| matches!(edit, PdfOperation::Redact(_)))
    {
        Some(index) if index + 1 < last => Err(PdfError::invalid(format!(
            "transaction refused: edit {} redacts, and edits after it would change what its \
             checks proved. Make redact the last edit (apply later edits as another \
             transaction, or before it). Nothing was written.",
            index + 1
        ))),
        _ => Ok(()),
    }
}

/// A `{page, index}` target names a position in one revision's `/Annots`,
/// so a transaction takes one only when `base_revision` pins that revision,
/// and never after an edit that removes annotations or moves pages, which
/// shifts later positions.
fn refuse_unsafe_positions(transaction: &PdfTransaction) -> Result<(), PdfError> {
    let mut removed_before = None;
    for (index, edit) in transaction.edits.iter().enumerate() {
        let number = index + 1;
        if edit.targets().iter().any(|target| target.is_position()) {
            if transaction.base_revision.is_none() {
                return Err(PdfError::invalid(format!(
                    "transaction refused: edit {number} addresses an annotation by page and \
                     index, which is safe only against the revision it was read from. Give \
                     base_revision, or address it by id. Nothing was written."
                )));
            }
            if let Some(remover) = removed_before {
                return Err(PdfError::invalid(format!(
                    "transaction refused: edit {number} addresses an annotation by page and \
                     index after edit {remover} removes annotations or moves pages, which \
                     shifts those positions. Address it by id, or apply it as its own \
                     transaction. Nothing was written."
                )));
            }
        }
        if edit.shifts_annotation_positions() {
            removed_before.get_or_insert(number);
        }
    }
    Ok(())
}

impl PdfVerificationSummary {
    /// What the lists say: a flag fails, an unverified check leaves the
    /// verdict incomplete.
    fn status(&self, preservation: &PdfPreservationReport) -> PdfVerificationStatus {
        let failed = !self.overlay_texts_missing.is_empty()
            || !self.overlay_texts_not_visible.is_empty()
            || self.overlay_collisions > 0
            || !self.fields_not_visible.is_empty()
            || !self.fields_not_set.is_empty()
            || !self.annotations_not_visible.is_empty()
            || !self.annotations_text_clipped.is_empty()
            || !self.annotations_without_appearance.is_empty()
            || !self.annotations_not_removed.is_empty()
            || !self.annotations_not_updated.is_empty()
            || !self.pages_mismatched.is_empty()
            || !self.watermarks_missing.is_empty()
            || !self.stamps_not_visible.is_empty()
            || !self.text_occluded.is_empty()
            || !self.redaction_leaks.is_empty()
            || preservation.found_changes();
        let unverified = !self.overlay_texts_unverified.is_empty()
            || !self.fields_unverified.is_empty()
            || !self.annotations_unverified.is_empty()
            || !self.stamps_unverified.is_empty()
            || !self.redaction_unverified.is_empty();
        if failed {
            PdfVerificationStatus::Failed
        } else if unverified {
            PdfVerificationStatus::Incomplete
        } else {
            PdfVerificationStatus::Passed
        }
    }
}

pub(crate) fn summarize(
    steps: &[PdfOperationOutcome],
    preservation: &PdfPreservationReport,
) -> PdfVerificationSummary {
    let mut summary = PdfVerificationSummary {
        overlay_texts_missing: Vec::new(),
        overlay_texts_not_visible: Vec::new(),
        overlay_texts_unverified: Vec::new(),
        overlay_collisions: 0,
        fields_not_visible: Vec::new(),
        fields_unverified: Vec::new(),
        fields_not_set: Vec::new(),
        annotations_not_visible: Vec::new(),
        annotations_unverified: Vec::new(),
        annotations_text_clipped: Vec::new(),
        annotations_without_appearance: Vec::new(),
        annotations_not_removed: Vec::new(),
        annotations_not_updated: Vec::new(),
        pages_mismatched: Vec::new(),
        watermarks_missing: Vec::new(),
        stamps_not_visible: Vec::new(),
        stamps_unverified: Vec::new(),
        text_occluded: Vec::new(),
        redaction_leaks: Vec::new(),
        redaction_unverified: Vec::new(),
        form_warnings: Vec::new(),
        status: PdfVerificationStatus::Passed,
        passed: true,
    };
    for (index, step) in steps.iter().enumerate() {
        let mismatched = |mismatches: &[PageMismatch]| {
            mismatches
                .iter()
                .map(|mismatch| format!("page {} (edit {})", mismatch.output_page, index + 1))
                .collect::<Vec<_>>()
        };
        match step {
            PdfOperationOutcome::Overlay(report) => {
                summary
                    .overlay_texts_missing
                    .extend(report.texts_missing.iter().cloned());
                summary.overlay_collisions += report.collision_count;
                for placement in &report.placements {
                    match placement.visible_in_render {
                        Some(true) => {}
                        Some(false) => summary
                            .overlay_texts_not_visible
                            .push(placement.text.clone()),
                        None => summary
                            .overlay_texts_unverified
                            .push(placement.text.clone()),
                    }
                }
            }
            PdfOperationOutcome::FillForm(report) => {
                for field in &report.filled {
                    if !field.set_as_requested {
                        summary.fields_not_set.push(field.name.clone());
                    }
                    match field.visible_in_render {
                        Some(true) => {}
                        Some(false) => summary.fields_not_visible.push(field.name.clone()),
                        None => summary.fields_unverified.push(field.name.clone()),
                    }
                }
                for warning in &report.warnings {
                    if !summary.form_warnings.contains(warning) {
                        summary.form_warnings.push(warning.clone());
                    }
                }
            }
            PdfOperationOutcome::Rotate(report) => summary
                .pages_mismatched
                .extend(mismatched(&report.mismatches)),
            PdfOperationOutcome::DeletePages(report)
            | PdfOperationOutcome::ReorderPages(report)
            | PdfOperationOutcome::InsertBlankPages(report) => summary
                .pages_mismatched
                .extend(mismatched(&report.mismatches)),
            PdfOperationOutcome::Crop(report) => summary
                .pages_mismatched
                .extend(mismatched(&report.mismatches)),
            PdfOperationOutcome::Flatten(report) => {
                summary.pages_mismatched.extend(
                    report
                        .pages_checked
                        .iter()
                        .filter(|page| !page.as_expected)
                        .map(|page| format!("page {} (edit {})", page.page, index + 1)),
                );
                for warning in &report.warnings {
                    if !summary.form_warnings.contains(warning) {
                        summary.form_warnings.push(warning.clone());
                    }
                }
            }
            PdfOperationOutcome::Watermark(report) => {
                for placement in &report.placements {
                    let page = placement.page;
                    if !placement.text_extracted {
                        summary.watermarks_missing.push(format!("page {page}"));
                    }
                    let name = format!("watermark on page {page}");
                    match placement.visible_in_render {
                        Some(true) => {}
                        Some(false) => summary.stamps_not_visible.push(name),
                        None => summary.stamps_unverified.push(name),
                    }
                    summary.text_occluded.extend(
                        placement
                            .occluded_text
                            .iter()
                            .map(|text| format!("page {page}: {text}")),
                    );
                }
            }
            PdfOperationOutcome::StampImage(report) => {
                let name = format!("image {} on page {}", report.asset, report.page);
                match report.visible_in_render {
                    Some(true) => {}
                    Some(false) => summary.stamps_not_visible.push(name),
                    None => summary.stamps_unverified.push(name),
                }
            }
            PdfOperationOutcome::Redact(report) => {
                let checks = &report.verification;
                for (name, check) in [
                    ("extraction", &checks.extraction),
                    ("raw_bytes", &checks.raw_bytes),
                    ("render", &checks.render),
                ] {
                    summary.redaction_leaks.extend(
                        check
                            .findings
                            .iter()
                            .map(|found| format!("{name}: {found}")),
                    );
                    summary
                        .redaction_unverified
                        .extend(check.not_run.iter().map(|why| format!("{name}: {why}")));
                }
            }
            PdfOperationOutcome::Annotate(report) => {
                for annotation in &report.annotations {
                    match &annotation.visible_in_render {
                        AnnotationVisibility::Visible
                        | AnnotationVisibility::NotApplicable { .. } => {}
                        AnnotationVisibility::NotVisible => {
                            summary.annotations_not_visible.push(annotation.id.clone())
                        }
                        AnnotationVisibility::Unverified { .. } => {
                            summary.annotations_unverified.push(annotation.id.clone())
                        }
                    }
                    if annotation.text_fits == Some(false) {
                        summary.annotations_text_clipped.push(annotation.id.clone());
                    }
                    if !annotation.has_appearance && annotation.kind != AnnotationKind::Link {
                        summary
                            .annotations_without_appearance
                            .push(annotation.id.clone());
                    }
                }
            }
            PdfOperationOutcome::RemoveAnnotations(report) => {
                for removal in &report.removed {
                    if !removal.removed_from_listing {
                        summary
                            .annotations_not_removed
                            .push(annotation_label(&removal.removed));
                    }
                }
            }
            PdfOperationOutcome::UpdateAnnotations(report) => {
                for outcome in &report.updated {
                    let label = annotation_label(&outcome.before);
                    if outcome.before.has_appearance && !outcome.has_appearance {
                        summary.annotations_without_appearance.push(label.clone());
                    }
                    if !outcome.updated_as_requested {
                        summary.annotations_not_updated.push(label);
                    }
                }
            }
        }
    }
    summary.status = summary.status(preservation);
    summary.passed = summary.status == PdfVerificationStatus::Passed;
    summary
}

#[cfg(test)]
mod tests {
    /// `passed` must fold `has_appearance`: pdfium regenerates an appearance
    /// at render time from bytes that carry no /AP (the matrix's save-only
    /// variant), so a `Visible` diff alone cannot prove a strict viewer
    /// draws it. Links are the exception — they have no appearance by
    /// design.
    #[test]
    fn a_visible_annotation_without_a_saved_appearance_does_not_pass() {
        use super::super::write::{AnnotateReport, AnnotationOutcome};
        let outcome = |kind: AnnotationKind, has_appearance: bool| AnnotationOutcome {
            id: format!("glasswork-{kind:?}-{has_appearance}"),
            kind,
            subtype: format!("{kind:?}"),
            page: 1,
            index: 0,
            rect: [0.0, 0.0, 10.0, 10.0],
            quads: Vec::new(),
            contents_read_back: None,
            author_read_back: None,
            has_appearance,
            visible_in_render: match kind {
                AnnotationKind::Link => AnnotationVisibility::NotApplicable {
                    reason: "link".to_string(),
                },
                _ => AnnotationVisibility::Visible,
            },
            text_fits: None,
            link_read_back: None,
        };
        let report = |annotations: Vec<AnnotationOutcome>| {
            PdfOperationOutcome::Annotate(AnnotateReport {
                source_revision: PdfRevision::of(b"a"),
                output_revision: PdfRevision::of(b"b"),
                annotations,
                annotations_before: 0,
                annotations_after: 0,
                note: "",
            })
        };
        let unchanged = PdfPreservationReport::unchanged();
        let clean = summarize(
            &[report(vec![
                outcome(AnnotationKind::Highlight, true),
                outcome(AnnotationKind::Link, false),
            ])],
            &unchanged,
        );
        assert!(clean.passed, "{clean:?}");
        assert!(clean.annotations_without_appearance.is_empty());

        let blank = summarize(
            &[report(vec![
                outcome(AnnotationKind::Highlight, true),
                outcome(AnnotationKind::StickyNote, false),
            ])],
            &unchanged,
        );
        assert!(!blank.passed, "{blank:?}");
        assert_eq!(
            blank.annotations_without_appearance,
            vec!["glasswork-StickyNote-false".to_string()]
        );
        assert!(blank.annotations_not_visible.is_empty());
    }

    /// A page op's mismatch fails the summary, named by page and edit.
    #[test]
    fn a_page_op_mismatch_fails_the_summary_by_page_and_edit() {
        let mismatch = PageMismatch {
            output_page: 2,
            source_page: Some(3),
            expected_size_points: [612.0, 792.0],
            found_size_points: [612.0, 792.0],
            expected_rotation_degrees: 0,
            found_rotation_degrees: 0,
            text_as_expected: false,
        };
        let report = |mismatches: Vec<PageMismatch>| PageOpsReport {
            source_revision: PdfRevision::of(b"a"),
            output_revision: PdfRevision::of(b"b"),
            page_count_before: 3,
            page_count_after: 3,
            page_map: vec![Some(3), Some(1), Some(2)],
            pages_checked: 3,
            mismatches,
            note: "",
        };
        let unchanged = PdfPreservationReport::unchanged();
        let clean = summarize(
            &[PdfOperationOutcome::ReorderPages(report(Vec::new()))],
            &unchanged,
        );
        assert!(clean.passed, "{clean:?}");
        let failed = summarize(
            &[
                PdfOperationOutcome::ReorderPages(report(Vec::new())),
                PdfOperationOutcome::DeletePages(report(vec![mismatch])),
            ],
            &unchanged,
        );
        assert_eq!(failed.status, PdfVerificationStatus::Failed);
        assert!(!failed.passed);
        assert_eq!(failed.pages_mismatched, ["page 2 (edit 2)"]);
    }

    /// A field that does not read back as asked fails the summary by name,
    /// and so does a flattened page that kept an annotation or lost ink;
    /// both are listed where the caller looks.
    #[test]
    fn a_field_not_set_and_a_page_not_flattened_fail_the_summary() {
        use super::super::write::{FilledField, FlattenedPage, FormFieldKind};
        let fill = |set_as_requested: bool| FillReport {
            source_revision: PdfRevision::of(b"a"),
            output_revision: PdfRevision::of(b"b"),
            filled: vec![FilledField {
                name: "Color".into(),
                kind: FormFieldKind::ComboBox,
                page: 1,
                read_back: Some("Red".into()),
                group_option: None,
                set_as_requested,
                visible_in_render: Some(true),
                nearby_text: None,
            }],
            form: crate::PdfFormTraits {
                xfa: crate::PdfXfa::None,
                usage_rights_signature: Some(false),
                sig_flags_append_only: Some(false),
            },
            warnings: Vec::new(),
            note: "",
        };
        let flatten = |annotations_left: usize, pixels_lost: usize| FlattenReport {
            source_revision: PdfRevision::of(b"b"),
            output_revision: PdfRevision::of(b"c"),
            pages: None,
            fields_flattened: vec!["Color".into()],
            annotations_flattened: Vec::new(),
            pages_checked: vec![FlattenedPage {
                page: 1,
                annotations_left,
                pixels_lost: Some(pixels_lost),
                pixels_gained: Some(0),
                as_expected: annotations_left == 0 && pixels_lost < 6,
            }],
            warnings: Vec::new(),
            note: "",
        };
        let unchanged = PdfPreservationReport::unchanged();
        let clean = summarize(
            &[
                PdfOperationOutcome::FillForm(fill(true)),
                PdfOperationOutcome::Flatten(flatten(0, 0)),
            ],
            &unchanged,
        );
        assert!(clean.passed, "{clean:?}");
        let failed = summarize(
            &[
                PdfOperationOutcome::FillForm(fill(false)),
                PdfOperationOutcome::Flatten(flatten(0, 0)),
            ],
            &unchanged,
        );
        assert_eq!(failed.status, PdfVerificationStatus::Failed);
        assert_eq!(failed.fields_not_set, ["Color"]);
        for (left, lost) in [(1, 0), (0, 6)] {
            let failed = summarize(
                &[
                    PdfOperationOutcome::FillForm(fill(true)),
                    PdfOperationOutcome::Flatten(flatten(left, lost)),
                ],
                &unchanged,
            );
            assert_eq!(failed.status, PdfVerificationStatus::Failed);
            assert_eq!(failed.pages_mismatched, ["page 1 (edit 2)"]);
        }
    }

    use super::super::write::{
        AnnotationOp, OverlayAlign, OverlayText, StickyNoteOp, TextMarkupOp,
    };
    use super::*;
    // File shims over the core; a host's own adapter is tested in the host.
    use crate::test_support::files::apply;
    use std::path::Path;

    fn form_bytes(dir: &Path) -> Vec<u8> {
        // The same hand-built AcroForm the write tests use, via its builder.
        let path = super::super::write::tests::acroform_fixture(dir, true);
        std::fs::read(path).unwrap()
    }

    fn open_or_skip(bytes: Vec<u8>) -> Option<PdfDocument> {
        match PdfDocument::open(bytes) {
            Ok(document) => Some(document),
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping transaction assertion: {error}");
                None
            }
            Err(error) => panic!("open failed: {error}"),
        }
    }

    fn sticky(contents: &str) -> AnnotationOp {
        AnnotationOp::StickyNote(StickyNoteOp {
            page: 1,
            at: [400.0, 500.0],
            contents: contents.to_string(),
            author: "Receipt".to_string(),
            color: [255, 220, 60],
        })
    }

    fn highlight(text: &str) -> AnnotationOp {
        AnnotationOp::Highlight(TextMarkupOp {
            page: 1,
            text: Some(text.to_string()),
            occurrence: None,
            rects: None,
            color: None,
            opacity: 1.0,
            contents: None,
            author: "Receipt".to_string(),
        })
    }

    fn stamp(text: &str, page: u32) -> PdfOperation {
        PdfOperation::Overlay {
            operations: vec![OverlayOp::Text(OverlayText {
                page,
                x: 72.0,
                y: 560.0,
                text: text.to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            })],
        }
    }

    #[test]
    fn a_transaction_chains_edits_into_one_receipt_with_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = open_or_skip(form_bytes(dir.path())) else {
            return;
        };
        let mut fields = BTreeMap::new();
        fields.insert("name".to_string(), FieldValue::Text("Receipt".to_string()));
        fields.insert("agree".to_string(), FieldValue::Checked(true));
        let transaction = PdfTransaction {
            base_revision: Some(document.revision().unwrap().clone()),
            actor: None,
            edits: vec![
                stamp("stamped first", 1),
                PdfOperation::FillForm { fields },
                PdfOperation::Annotate {
                    annotations: vec![sticky("noted third")],
                },
                PdfOperation::Rotate {
                    degrees: 90,
                    pages: None,
                },
            ],
        };
        let (output, receipt) = document.apply(&transaction).unwrap();
        assert!(receipt.base_revision_guarded);
        assert_eq!(receipt.base_revision, *document.revision().unwrap());
        assert_eq!(receipt.output_revision, *output.revision().unwrap());
        assert_ne!(receipt.base_revision, receipt.output_revision);
        assert_eq!(receipt.steps.len(), 4);
        // Each step's source is the previous step's output: an auditable chain.
        let revisions: Vec<(&PdfRevision, &PdfRevision)> = receipt
            .steps
            .iter()
            .map(|step| match step {
                PdfOperationOutcome::Overlay(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::FillForm(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::Rotate(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::Annotate(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::RemoveAnnotations(r) => {
                    (&r.source_revision, &r.output_revision)
                }
                PdfOperationOutcome::UpdateAnnotations(r) => {
                    (&r.source_revision, &r.output_revision)
                }
                PdfOperationOutcome::DeletePages(r)
                | PdfOperationOutcome::ReorderPages(r)
                | PdfOperationOutcome::InsertBlankPages(r) => {
                    (&r.source_revision, &r.output_revision)
                }
                PdfOperationOutcome::Crop(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::Flatten(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::Watermark(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::StampImage(r) => (&r.source_revision, &r.output_revision),
                PdfOperationOutcome::Redact(r) => (&r.source_revision, &r.output_revision),
            })
            .collect();
        assert_eq!(revisions[0].0, document.revision().unwrap());
        assert_eq!(revisions[0].1, revisions[1].0);
        assert_eq!(revisions[1].1, revisions[2].0);
        assert_eq!(revisions[2].1, revisions[3].0);
        assert_eq!(revisions[3].1, output.revision().unwrap());
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        // And the output really carries all four edits.
        assert_eq!(output.search("stamped first", 5).unwrap().len(), 1);
        let notes = output.annotations().unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.contents.as_deref() == Some("noted third")),
            "{notes:?}"
        );
        let name = output.form_fields().unwrap();
        assert_eq!(
            name.iter()
                .find(|f| f.name == "name")
                .unwrap()
                .value
                .as_deref(),
            Some("Receipt")
        );
    }

    /// The ordering conflict the design flags: a highlight relies on
    /// pdfium's render-time generator, a sticky note on its own appearance
    /// — both in one step, both must come out visible.
    #[test]
    fn a_transaction_mixing_highlight_and_sticky_note_passes() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = open_or_skip(form_bytes(dir.path())) else {
            return;
        };
        let transaction = PdfTransaction {
            base_revision: Some(document.revision().unwrap().clone()),
            actor: None,
            edits: vec![PdfOperation::Annotate {
                annotations: vec![highlight("Name:"), sticky("mixed")],
            }],
        };
        let (output, receipt) = document.apply(&transaction).unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        assert!(receipt.verification.annotations_not_visible.is_empty());
        assert!(receipt.verification.annotations_unverified.is_empty());
        let PdfOperationOutcome::Annotate(report) = &receipt.steps[0] else {
            panic!("expected an annotate step");
        };
        assert_eq!(report.annotations.len(), 2);
        assert!(
            report.annotations.iter().all(|a| a.has_appearance),
            "{report:?}"
        );
        // The form's own widgets survived beside the new annotations.
        assert_eq!(output.form_fields().unwrap().len(), 3);
        assert_eq!(output.annotations().unwrap().len(), 5);
    }

    #[test]
    fn a_stale_base_revision_is_refused_naming_both() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = open_or_skip(form_bytes(dir.path())) else {
            return;
        };
        let stale = PdfRevision {
            byte_size: 1,
            content_hash: "deadbeef".to_string(),
        };
        let transaction = PdfTransaction {
            base_revision: Some(stale),
            actor: None,
            edits: vec![stamp("never", 1)],
        };
        let error = document.apply(&transaction).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::StaleRevision, "{error}");
        assert!(error.message.contains("deadbeef"), "{error}");
        assert!(
            error
                .message
                .contains(&document.revision().unwrap().content_hash),
            "{error}"
        );
        // Without a base revision the transaction applies and says so.
        let unguarded = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![stamp("unguarded", 1)],
        };
        let (_, receipt) = document.apply(&unguarded).unwrap();
        assert!(!receipt.base_revision_guarded);
        assert_eq!(receipt.base_revision, *document.revision().unwrap());
    }

    #[test]
    fn a_failing_edit_aborts_the_whole_transaction_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let source = super::super::write::tests::acroform_fixture(dir.path(), true);
        let output = dir.path().join("never.pdf");
        let transaction = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![
                stamp("first is fine", 1),
                stamp("page nine does not exist", 9),
            ],
        };
        let error = match apply(&source, &output, &transaction) {
            Err(error) => error,
            Ok(written) => panic!("applied: {written:?}"),
        };
        if error.is_backend_unavailable() {
            eprintln!("Skipping: {error}");
            return;
        }
        // The step's own kind survives the transaction's "edit 2 of 2".
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("edit 2 of 2"), "{error}");
        assert!(error.message.contains("out of range"), "{error}");
        assert!(
            !output.exists(),
            "no output may exist for a failed transaction"
        );
        // The summary flags what verification found: a collision is not a pass.
        let bytes = std::fs::read(&source).unwrap();
        let document = PdfDocument::open(bytes).unwrap();
        let label = document
            .page_content(1)
            .unwrap()
            .text_spans
            .into_iter()
            .find(|span| span.text.contains("Name"))
            .unwrap();
        let colliding = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![PdfOperation::Overlay {
                operations: vec![OverlayOp::Text(OverlayText {
                    page: 1,
                    x: label.bbox[0] + 2.0,
                    y: label.bbox[1] + 1.0,
                    text: "ACROSS THE LABEL".to_string(),
                    size: 10.0,
                    align: OverlayAlign::Left,
                })],
            }],
        };
        let (_, receipt) = document.apply(&colliding).unwrap();
        assert!(!receipt.verification.passed);
        assert!(
            receipt.verification.overlay_collisions >= 1,
            "{:?}",
            receipt.verification
        );
    }

    #[test]
    fn replaying_a_transaction_on_the_same_base_is_semantically_identical() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = open_or_skip(form_bytes(dir.path())) else {
            return;
        };
        let mut fields = BTreeMap::new();
        fields.insert("name".to_string(), FieldValue::Text("Replay".to_string()));
        let transaction = PdfTransaction {
            base_revision: Some(document.revision().unwrap().clone()),
            actor: None,
            edits: vec![
                stamp("replayed", 1),
                PdfOperation::FillForm { fields },
                PdfOperation::Annotate {
                    annotations: vec![sticky("replayed note")],
                },
            ],
        };
        let (first, first_receipt) = document.apply(&transaction).unwrap();
        let (second, second_receipt) = document.apply(&transaction).unwrap();
        assert_eq!(first.page_count(), second.page_count());
        // Semantic identity: text, links, and annotations minus the ids and
        // dates a fresh creation necessarily stamps.
        let first_content = first.page_content(1).unwrap();
        let second_content = second.page_content(1).unwrap();
        assert_eq!(first_content.text_spans, second_content.text_spans);
        assert_eq!(first_content.links, second_content.links);
        let shape = |content: &super::super::PdfPageContent| {
            content
                .annotations
                .iter()
                .map(|a| {
                    (
                        a.kind,
                        a.rect,
                        a.contents.clone(),
                        a.author.clone(),
                        a.has_appearance,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(shape(&first_content), shape(&second_content));
        assert!(first_content.annotations.iter().any(|a| a.id.is_some()));
        assert_ne!(
            first_content.annotations.last().unwrap().id,
            second_content.annotations.last().unwrap().id,
            "each run mints its own /NM"
        );
        assert_eq!(
            first
                .form_fields()
                .unwrap()
                .iter()
                .map(|f| f.value.clone())
                .collect::<Vec<_>>(),
            second
                .form_fields()
                .unwrap()
                .iter()
                .map(|f| f.value.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(first_receipt.verification, second_receipt.verification);
        assert_eq!(
            first.annotations().unwrap().len(),
            second.annotations().unwrap().len()
        );
        // Byte-identical output is measured, not promised: PDFium stamps a
        // modification date into filled fields, and every annotation gets a
        // fresh /NM uuid and dates (expected: false).
        eprintln!(
            "replay bytes identical (with an annotate step): {}",
            first.revision() == second.revision()
        );
    }

    /// serde ignores unknown keys by default. A transaction or op whose
    /// extra key was dropped would run a different edit than was asked:
    /// `page:[2]` (for `pages`) beside `rotate` would rotate every page, and
    /// a misspelled guard would run unguarded. Both are refused, naming the
    /// key.
    #[test]
    fn unknown_transaction_and_op_fields_are_refused_by_name() {
        let op = serde_json::from_value::<PdfOperation>(serde_json::json!({
            "op": "rotate", "degrees": 90, "page": [2]
        }))
        .unwrap_err()
        .to_string();
        assert!(op.contains("page"), "{op}");
        let rotate = serde_json::from_value::<PdfOperation>(serde_json::json!({
            "op": "rotate", "degrees": 90, "pages": [2]
        }))
        .unwrap();
        assert!(
            matches!(&rotate, PdfOperation::Rotate { pages: Some(pages), .. } if pages == &[2]),
            "{rotate:?}"
        );
        let transaction = serde_json::from_value::<PdfTransaction>(serde_json::json!({
            "base_revison": {"byte_size": 1, "content_hash": "a"},
            "edits": [{"op": "rotate", "degrees": 90}]
        }))
        .unwrap_err()
        .to_string();
        assert!(transaction.contains("base_revison"), "{transaction}");
        let nested = serde_json::from_value::<PdfTransaction>(serde_json::json!({
            "edits": [{"op": "fill_form", "fields": {}, "bogus": true}]
        }))
        .unwrap_err()
        .to_string();
        assert!(nested.contains("bogus"), "{nested}");
    }

    /// The wire is snake_case, and the camelCase a published manifest or an
    /// older caller wrote is still read, so a legacy guard is never dropped.
    #[test]
    fn the_wire_is_snake_case_and_legacy_camel_case_still_reads() {
        let revision = PdfRevision::of(b"base");
        let written = serde_json::to_value(PdfTransaction {
            base_revision: Some(revision.clone()),
            actor: None,
            edits: vec![PdfOperation::Rotate {
                degrees: 90,
                pages: None,
            }],
        })
        .unwrap();
        assert_eq!(written["base_revision"]["byte_size"], 4, "{written}");
        assert_eq!(
            written["base_revision"]["content_hash"], revision.content_hash,
            "{written}"
        );
        let legacy: PdfTransaction = serde_json::from_value(serde_json::json!({
            "baseRevision": {"byteSize": 4, "contentHash": revision.content_hash},
            "edits": [{"op": "rotate", "degrees": 90}]
        }))
        .unwrap();
        assert_eq!(legacy.base_revision, Some(revision));
    }

    #[test]
    #[cfg(feature = "schema")]
    fn annotation_input_schemas_use_one_based_pages() {
        for schema in [
            serde_json::to_value(schemars::schema_for!(crate::StickyNoteOp)).unwrap(),
            serde_json::to_value(schemars::schema_for!(crate::FreeTextOp)).unwrap(),
            serde_json::to_value(schemars::schema_for!(crate::TextMarkupOp)).unwrap(),
            serde_json::to_value(schemars::schema_for!(crate::SquareOp)).unwrap(),
            serde_json::to_value(schemars::schema_for!(crate::LinkOp)).unwrap(),
        ] {
            assert_eq!(schema["properties"]["page"]["minimum"].as_f64(), Some(1.0));
        }
        let target = serde_json::to_value(schemars::schema_for!(crate::AnnotationRef)).unwrap();
        let position = target["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"].get("page").is_some())
            .unwrap();
        assert_eq!(
            position["properties"]["page"]["minimum"].as_f64(),
            Some(1.0)
        );
    }

    /// OP KIND LOCK — `testing::kinds()` lists exactly `PdfOperation`'s
    /// variants, read from its declaration, and each kind's representative
    /// edit is an op of that kind. A new op fails to compile until `kind`,
    /// `touched_pages`, `page_map` and `representative_edit` handle it; this
    /// catches a kind left out of the list.
    #[test]
    fn every_op_kind_is_listed_with_a_representative_edit_of_that_kind() {
        let source = include_str!("transaction.rs");
        let body = source
            .split_once("pub enum PdfOperation {")
            .and_then(|(_, rest)| rest.split_once("\n}"))
            .expect("PdfOperation is declared")
            .0;
        let variant = regex::Regex::new(r"(?m)^    ([A-Z]\w*)\b").unwrap();
        let declared: Vec<String> = variant
            .captures_iter(body)
            .map(|capture| capture[1].to_string())
            .collect();
        assert!(declared.len() >= 4, "{declared:?}");
        let listed: Vec<String> = crate::testing::kinds()
            .iter()
            .map(|kind| format!("{kind:?}"))
            .collect();
        assert_eq!(listed, declared);
        for (kind, edit) in crate::testing::representative_edits() {
            assert_eq!(edit.kind(), kind);
        }
    }

    /// A transaction's preservation check reads every untouched page of the
    /// source and the output, so an edit on one page costs time linear in
    /// the document; linear, not worse.
    #[test]
    fn apply_with_its_preservation_check_grows_linearly() {
        use super::super::tests::{
            assert_growth_within, text_pdf_of_pages, GROWTH_BASE_PAGES, GROWTH_STEP,
            LINEAR_GROWTH_BOUND,
        };
        let dir = tempfile::tempdir().unwrap();
        let open = |pages: usize| {
            PdfDocument::open(std::fs::read(text_pdf_of_pages(dir.path(), pages)).unwrap())
        };
        let Some(small) = open_or_skip_result(open(GROWTH_BASE_PAGES)) else {
            return;
        };
        let large = open(GROWTH_BASE_PAGES * GROWTH_STEP as usize).unwrap();
        let timed = |document: &PdfDocument| {
            let transaction = PdfTransaction {
                base_revision: None,
                actor: None,
                // Below the fixture's text lines, so nothing collides.
                edits: vec![PdfOperation::Overlay {
                    operations: vec![OverlayOp::Text(OverlayText {
                        page: 1,
                        x: 72.0,
                        y: 40.0,
                        text: "Stamped on page one".to_string(),
                        size: 9.0,
                        align: OverlayAlign::Left,
                    })],
                }],
            };
            let started = std::time::Instant::now();
            let (_, receipt) = document.apply(&transaction).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(
                receipt.preservation.untouched_pages.len(),
                document.page_count() - 1
            );
            assert!(receipt.verification.passed, "{:?}", receipt.verification);
            elapsed
        };
        assert_growth_within(
            "apply one overlay with its preservation check",
            LINEAR_GROWTH_BOUND,
            || timed(&small),
            || timed(&large),
        );
    }

    fn open_or_skip_result(result: Result<PdfDocument, PdfError>) -> Option<PdfDocument> {
        crate::testing::pdfium_or_skip(result, "open")
    }

    /// The generated schema offers exactly the ops `PdfOperation` has, read
    /// from its declaration, and embeds with no `$ref` to resolve.
    #[cfg(feature = "schema")]
    #[test]
    fn the_generated_operation_schema_offers_every_op() {
        let source = include_str!("transaction.rs");
        let body = source
            .split_once("pub enum PdfOperation {")
            .and_then(|(_, rest)| rest.split_once("\n}"))
            .expect("PdfOperation is declared")
            .0;
        let variant = regex::Regex::new(r"(?m)^    ([A-Z]\w*)\b").unwrap();
        let mut declared: Vec<String> = variant
            .captures_iter(body)
            .map(|capture| {
                capture[1]
                    .chars()
                    .enumerate()
                    .flat_map(|(index, character)| {
                        let lower = character.to_ascii_lowercase();
                        if character.is_ascii_uppercase() && index > 0 {
                            vec!['_', lower]
                        } else {
                            vec![lower]
                        }
                    })
                    .collect()
            })
            .collect();
        declared.sort();
        let schema = pdf_operation_schema();
        let mut offered: Vec<String> = schema["oneOf"]
            .as_array()
            .expect("one branch per op")
            .iter()
            .map(|branch| {
                branch["properties"]["op"]["enum"][0]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        offered.sort();
        assert!(declared.len() >= 4, "{declared:?}");
        assert_eq!(offered, declared);
        assert!(!schema.to_string().contains("$ref"), "{schema}");
        // Page numbers are 1-based wherever an op names pages.
        let property = |op: &str, field: &str| {
            schema["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .find(|branch| branch["properties"]["op"]["enum"][0] == op)
                .map(|branch| branch["properties"][field].clone())
                .unwrap()
        };
        for (op, field) in [
            ("rotate", "pages"),
            ("delete_pages", "pages"),
            ("reorder_pages", "order"),
            ("crop", "pages"),
        ] {
            assert_eq!(property(op, field)["items"]["minimum"], 1.0, "{op}.{field}");
        }
        assert_eq!(property("insert_blank_pages", "count")["minimum"], 1.0);
        assert_eq!(property("insert_blank_pages", "after")["minimum"], 0.0);
        // Every object with named fields says the rest are refused, as the
        // types do: overlay and annotation items included, whose newtype
        // variants lose it unless their enum denies unknown fields too.
        fn open_objects(node: &serde_json::Value, path: &str, out: &mut Vec<String>) {
            match node {
                serde_json::Value::Object(map) => {
                    if map.contains_key("properties")
                        && map.get("additionalProperties") != Some(&serde_json::Value::Bool(false))
                    {
                        out.push(path.to_string());
                    }
                    for (key, child) in map {
                        open_objects(child, &format!("{path}/{key}"), out);
                    }
                }
                serde_json::Value::Array(items) => {
                    for (index, child) in items.iter().enumerate() {
                        open_objects(child, &format!("{path}/{index}"), out);
                    }
                }
                _ => {}
            }
        }
        let mut open = Vec::new();
        open_objects(&schema, "", &mut open);
        assert!(
            open.is_empty(),
            "objects that admit unknown fields: {open:?}"
        );
    }
}
