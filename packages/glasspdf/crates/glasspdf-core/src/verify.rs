//! Re-verify a transaction against output bytes, with nothing but the base
//! bytes, the transaction and the output: what a host does with a receipt
//! it did not produce, or with a file that claims to be an edit's output.
//!
//! Two questions, answered separately:
//!
//! - Reproducibility: the transaction is replayed on the base and the
//!   replay's own receipt is verified (`replay_receipt_status`). This proves
//!   what this implementation produces, not what the supplied output is.
//! - Correctness of the supplied output (`supplied_output_status`): it must
//!   equal the replay semantically on every page (size, rotation,
//!   normalized text, links, annotations counted as a multiset, image
//!   count, field values), and every step's own checks are re-run on it,
//!   against the same baselines the step used: overlay text extraction and
//!   visibility, filled-field ink, each created annotation's appearance
//!   stream and visibility, each removed annotation's absence from the
//!   listing, each updated annotation's contents, author and appearance,
//!   each filled field's read-back, each flattened page's leftover
//!   annotations and lost ink, each watermark's text extraction,
//!   visibility and hidden text, each image stamp's visibility, and a
//!   redaction's extraction, raw-byte and render checks. An
//!   output whose annotations lost their `/AP` fails here even though
//!   PDFium would draw them, because a strict viewer would not. What a
//!   watermark or an image stamp drew is also held to the replay's: its
//!   bounds must render alike in both, by the rule its own visibility check
//!   uses (fewer than 6 pixels moved by the threshold: 48 per channel for a
//!   stamp, a watermark's own faint threshold for a watermark), so an
//!   output carrying another image, or a watermark in another colour, size
//!   or angle, fails.
//!
//! A step's checks re-run on a transaction's final output, not on the
//! step's own: a later step can cover an earlier one's ink (a white rect
//! over an overlay text, a filled square over a note). So those checks also
//! run on the replay's final output, and one that fails there too is the
//! transaction's doing, which the replay's receipt already measured step by
//! step; only what the supplied output alone fails counts against it.
//!
//! Not checked: what an appearance draws. A created annotation's `/AP` must
//! be present and its rect must change colour, and a filled widget must add
//! ink, but a `free_text` or stamp appearance that draws other words, or a
//! widget whose appearance shows a value other than its `/V`, still passes.
//! Overlay rectangles carry no check of their own, in the receipt or here,
//! so an output without one passes. A watermark or an image stamp that
//! renders within that rule of the replay's passes too (a stamp differing
//! in a few faint pixels, a watermark whose opacity differs slightly): the
//! comparison is of pixels at the verification width, not of the embedded
//! image's bytes or the watermark's graphics state.
//!
//! Page ops (rotate, crop, delete, reorder, insert blank pages) re-run
//! nothing of their own on the supplied output: what they check, each
//! page's size, rotation and text against its source, is what the page by
//! page comparison with the replay compares, and the replay's receipt
//! checked it step by step. A step whose checks address pages by number
//! (fill, annotate, flatten, and the removal and update of
//! annotations)
//! cannot yet be followed through a later edit that moves pages, so such a
//! transaction is refused, not verified. Overlay checks follow composed
//! page maps through reorder, insert and delete; intentionally deleted
//! placements have no final-output check.
//!
//! Replay is semantic, not byte-level: the output carries the `/NM` ids and
//! dates the original run's host minted, which a replay cannot reproduce,
//! so exactly those are left out of the comparison.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde::Serialize;

use super::preservation::{
    page_snapshot, preservation_report, AnnotationSignature, PageSnapshot, PdfPreservationReport,
};
use super::transaction::{compose, summarize, AppliedStep};
use super::write::{recheck_update, stamp_renders_unlike, watermark_renders_unlike};
use super::{
    backend, AnnotationInfo, AnnotationVisibility, PdfDocument, PdfEditReceipt, PdfError,
    PdfErrorKind, PdfHooks, PdfOperation, PdfOperationOutcome, PdfPassword, PdfTransaction,
    PdfVerificationStatus, PdfVerificationSummary, SystemHooks,
};

/// What [`verify_transaction`] found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfVerificationReport {
    /// The worse of `replay_receipt_status` and `supplied_output_status`.
    pub status: PdfVerificationStatus,
    /// The replay's own receipt: whether this transaction on this base
    /// yields an output that passes its checks.
    pub replay_receipt_status: PdfVerificationStatus,
    /// The supplied output: semantic equality with the replay, and every
    /// step's checks re-run on it.
    pub supplied_output_status: PdfVerificationStatus,
    /// Every failed comparison or check, one sentence each, naming the page,
    /// text, field or annotation.
    pub differences: Vec<String>,
    pub coverage: PdfVerificationCoverage,
}

/// How much [`verify_transaction`] compared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfVerificationCoverage {
    /// Pages compared between the replay and the supplied output.
    pub pages_compared: usize,
    /// Pages in the replay's output.
    pub pages_total: usize,
    /// The checks that ran, by name.
    pub checks_run: Vec<String>,
    /// Each check that could not run, and why; any entry makes the status
    /// at best `incomplete`.
    pub checks_not_run: Vec<String>,
}

/// Replay `transaction` on `base`, then compare the replay with `output`
/// and re-run every step's checks on `output`. Fails (as an error, not a
/// verdict) when `base` does not open, is not the transaction's
/// `base_revision` (`StaleRevision`), the replay itself fails or is
/// cancelled, or an edit whose checks address pages comes before one that
/// moves pages (`Unsupported`); all of that is settled before `output` is
/// read. An `output`
/// that does not open is a `failed` verdict. `base` must be unencrypted or,
/// like every open without a password, readable without one; a document
/// opened with the host's password re-verifies through its edit session
/// ([`PdfEditSession::verify_current`](crate::PdfEditSession::verify_current)). The replay
/// runs twice: once for its receipt and final output, once to re-run each
/// step's checks on the supplied output and on that final output.
pub fn verify_transaction(
    base: &[u8],
    transaction: &PdfTransaction,
    output: &[u8],
) -> Result<PdfVerificationReport, PdfError> {
    verify_transaction_with_hooks(base, transaction, output, Arc::new(SystemHooks))
}

/// [`verify_transaction`] with every document it opens bound to `hooks`
/// (the replay and the re-reads of both outputs, so a Stop reaches them
/// all): how a host verifies a transaction whose `stamp_image` names an
/// asset, which the replay resolves through `hooks` again. The host must resolve the
/// reference to the same bytes as the original run did (each report's
/// `asset_sha256` records them); other bytes replay to another image, whose
/// pixels differ from the output's inside the stamp's bounds, and the
/// output fails.
pub fn verify_transaction_with_hooks(
    base: &[u8],
    transaction: &PdfTransaction,
    output: &[u8],
    hooks: Arc<dyn PdfHooks>,
) -> Result<PdfVerificationReport, PdfError> {
    verify_with(base, transaction, output, hooks, None)
}

/// [`verify_transaction_with_hooks`] opening the base, the replay and the
/// supplied output with the host's `password`: an edit session re-verifies
/// an encrypted document with the password it was opened with
/// ([`PdfEditSession::verify_current`](crate::PdfEditSession::verify_current)),
/// and the output of a write stays encrypted under it.
pub(super) fn verify_with(
    base: &[u8],
    transaction: &PdfTransaction,
    output: &[u8],
    hooks: Arc<dyn PdfHooks>,
    password: Option<Arc<PdfPassword>>,
) -> Result<PdfVerificationReport, PdfError> {
    let source = PdfDocument::open_bytes(base.to_vec(), password.clone(), hooks.clone())?;
    refuse_checks_across_page_moves(transaction)?;
    let (replayed, receipt) = source.apply(transaction)?;
    // The outputs' re-reads carry the host's hooks too, so a Stop reaches
    // their opens, snapshots and re-checks, not only the replays. Reads
    // never resolve an asset.
    let reopen = |bytes: Vec<u8>| PdfDocument::open_bytes(bytes, password.clone(), hooks.clone());
    let supplied = match reopen(output.to_vec()) {
        Ok(document) => document,
        Err(error) if error.kind == PdfErrorKind::Malformed => {
            let difference = format!("output: does not open as a PDF: {error}");
            return Ok(refuted_unread(replayed.page_count(), &receipt, difference));
        }
        Err(error) => return Err(error),
    };
    // Every step's checks address pages of the replay's output, so the
    // supplied output must have its page count.
    if supplied.page_count() != replayed.page_count() {
        let difference = format!(
            "output: has {} page(s); every replay has {}",
            supplied.page_count(),
            replayed.page_count()
        );
        return Ok(refuted_unread(replayed.page_count(), &receipt, difference));
    }
    // A fresh parse: the replay's output was rendered by its own checks,
    // which fills in-memory appearances its bytes may lack. Both outputs
    // are read before anything renders them, so their annotations'
    // has_appearance is what their bytes carry.
    let replayed = reopen(replayed.bytes()?.into_owned())?;
    let replay_pages = snapshots(&replayed)?;
    let supplied_pages = snapshots(&supplied)?;
    let mut supplied_target = Target::new(&supplied)?;
    let mut replay_target = Target::new(&replayed)?;

    let mut supplied_steps = Vec::with_capacity(transaction.edits.len());
    let mut step_differences = Vec::new();
    // Where each base page ends up, step by step.
    let mut positions: Vec<Option<u32>> = (1..=source.page_count() as u32).map(Some).collect();
    let mut step_index = 0;
    source.apply_observed(transaction, |step| {
        compose(
            &mut positions,
            &step.edit.page_map(step.source.page_count()),
        );
        let overlay_pages = matches!(step.edit, PdfOperation::Overlay { .. }).then(|| {
            final_page_map(
                step.source.page_count(),
                &transaction.edits[step_index + 1..],
            )
        });
        let (outcome, found) = recheck_step(
            &step,
            &mut supplied_target,
            &mut replay_target,
            overlay_pages.as_deref(),
        )?;
        step_index += 1;
        supplied_steps.push(outcome);
        step_differences.extend(found);
        Ok(())
    })?;

    // The fields a fill named or a flatten removed, as the receipt did.
    let flattened = receipt.steps.iter().filter_map(|step| match step {
        PdfOperationOutcome::Flatten(report) => Some(report.fields_flattened.iter().cloned()),
        _ => None,
    });
    let named_fields: BTreeSet<String> = transaction
        .edits
        .iter()
        .filter_map(|edit| match edit {
            PdfOperation::FillForm { fields } => Some(fields.keys().cloned()),
            _ => None,
        })
        .flatten()
        .chain(flattened.flatten())
        .collect();
    let untouched: Vec<(u32, u32)> = receipt
        .preservation
        .untouched_pages
        .iter()
        .filter_map(|page| Some((*page, positions.get(*page as usize - 1).copied()??)))
        .filter(|(_, page)| *page as usize <= supplied.page_count())
        .collect();
    let supplied_preservation =
        preservation_report(&source, &supplied, &untouched, &named_fields, &positions)?;
    let supplied_summary = summarize(&supplied_steps, &supplied_preservation);

    // The supplied output's findings, then the replay's own.
    let mut differences = Vec::new();
    compare_pages(&replay_pages, &supplied_pages, &mut differences);
    compare_fields(&replayed, &supplied, &mut differences)?;
    differences.extend(step_differences);
    differences.extend(preservation_findings(&supplied_preservation));
    let mut checks_not_run = Vec::new();
    describe(
        "output",
        &supplied_summary,
        &mut differences,
        &mut checks_not_run,
    );
    let supplied_status = if differences.is_empty() && checks_not_run.is_empty() {
        PdfVerificationStatus::Passed
    } else if differences.is_empty() {
        PdfVerificationStatus::Incomplete
    } else {
        PdfVerificationStatus::Failed
    };
    replay_findings(&receipt, &mut differences, &mut checks_not_run);
    let replay_status = receipt.verification.status;
    Ok(PdfVerificationReport {
        status: replay_status.max(supplied_status),
        replay_receipt_status: replay_status,
        supplied_output_status: supplied_status,
        differences,
        coverage: PdfVerificationCoverage {
            pages_compared: supplied_pages.len(),
            pages_total: replay_pages.len(),
            checks_run: checks_run(transaction),
            checks_not_run,
        },
    })
}

/// Follow the remaining, already successfully replayed edits. Unlike an
/// output page number, a source page can disappear; compose keeps that None
/// through every later move so a deleted overlay is not checked on a neighbor.
fn final_page_map(mut count: usize, edits: &[PdfOperation]) -> Vec<Option<u32>> {
    let mut map = (1..=count as u32).map(Some).collect::<Vec<_>>();
    for edit in edits {
        compose(&mut map, &edit.page_map(count));
        match edit {
            PdfOperation::DeletePages { pages } => count -= pages.len(),
            PdfOperation::InsertBlankPages {
                count: inserted, ..
            } => count += *inserted as usize,
            _ => {}
        }
    }
    map
}

/// Refuse a transaction in which an edit whose checks address pages by
/// number comes before an edit that moves pages: its checks would land on
/// whatever page took that number. Exhaustive, so a new op must say whether
/// its recheck addresses pages.
fn refuse_checks_across_page_moves(transaction: &PdfTransaction) -> Result<(), PdfError> {
    let addresses_pages = |edit: &PdfOperation| match edit {
        PdfOperation::FillForm { .. }
        | PdfOperation::Annotate { .. }
        | PdfOperation::RemoveAnnotations { .. }
        | PdfOperation::UpdateAnnotations { .. }
        | PdfOperation::Flatten { .. }
        | PdfOperation::Watermark(_)
        | PdfOperation::StampImage(_)
        | PdfOperation::Redact(_) => true,
        PdfOperation::Overlay { .. }
        | PdfOperation::Rotate { .. }
        | PdfOperation::Crop { .. }
        | PdfOperation::DeletePages { .. }
        | PdfOperation::ReorderPages { .. }
        | PdfOperation::InsertBlankPages { .. } => false,
    };
    let Some(mover) = transaction
        .edits
        .iter()
        .rposition(PdfOperation::moves_pages)
    else {
        return Ok(());
    };
    match transaction.edits[..mover].iter().position(addresses_pages) {
        Some(checked) => Err(PdfError::unsupported(format!(
            "verify_transaction cannot yet follow edit {}'s pages through edit {}, which moves \
             pages, so it cannot place edit {}'s checks on the output. Nothing was verified. \
             Verify a transaction that moves pages first, or the edits as separate \
             transactions.",
            checked + 1,
            mover + 1,
            checked + 1
        ))),
        None => Ok(()),
    }
}

/// The verdict for an output refuted before any comparison (it does not
/// open, or has the wrong page count), with the replay's own findings:
/// nothing else about the output was compared.
fn refuted_unread(
    pages_total: usize,
    receipt: &PdfEditReceipt,
    difference: String,
) -> PdfVerificationReport {
    let mut differences = vec![difference];
    let mut checks_not_run = Vec::new();
    replay_findings(receipt, &mut differences, &mut checks_not_run);
    PdfVerificationReport {
        status: PdfVerificationStatus::Failed,
        replay_receipt_status: receipt.verification.status,
        supplied_output_status: PdfVerificationStatus::Failed,
        differences,
        coverage: PdfVerificationCoverage {
            pages_compared: 0,
            pages_total,
            checks_run: vec![
                "replay".to_string(),
                "open".to_string(),
                "page_count".to_string(),
            ],
            checks_not_run,
        },
    }
}

/// The replay receipt's own flags, unverified checks, collisions and
/// preservation changes, each sentence prefixed `replay:`.
fn replay_findings(
    receipt: &PdfEditReceipt,
    differences: &mut Vec<String>,
    checks_not_run: &mut Vec<String>,
) {
    describe("replay", &receipt.verification, differences, checks_not_run);
    if receipt.verification.overlay_collisions > 0 {
        differences.push(format!(
            "replay: {} overlay text(s) land on existing text",
            receipt.verification.overlay_collisions
        ));
    }
    differences.extend(
        preservation_findings(&receipt.preservation)
            .into_iter()
            .map(|finding| finding.replacen("output:", "replay:", 1)),
    );
}

/// An output a step's checks are re-run on, with the annotations no
/// earlier step matched yet, as its bytes carry them.
struct Target<'a> {
    document: &'a PdfDocument,
    unmatched: Vec<AnnotationInfo>,
}

impl<'a> Target<'a> {
    /// Call before anything renders `document`.
    fn new(document: &'a PdfDocument) -> Result<Self, PdfError> {
        Ok(Self {
            document,
            unmatched: document.annotations()?,
        })
    }
}

/// One step's checks re-run on the supplied output, as the outcome the
/// step would have reported for it, and a sentence for each difference
/// from the replay the step's checks found: a created annotation the
/// output does not carry, or a watermark or image stamp whose bounds render
/// unlike the replay's.
///
/// The checks a later step can defeat also run on the replay's final
/// output, and each one that fails there too is cleared here (set to its
/// passing value): the transaction hid it, so it says nothing about the
/// supplied output. The outcome only feeds the supplied output's summary.
/// Today that is the visibility of an overlay text, a created annotation,
/// a watermark and an image stamp, and the text a watermark hides: a later
/// overlay, annotation, watermark or stamp can draw over any of them, or
/// over the text under a watermark. A created
/// annotation the final output lacks (a later step removed it, or updated
/// its contents or author) is skipped when the replay lacks it too, and so
/// are a removal and an update a later step undid (annotating the same
/// again, or updating the same annotation). A fill's ink needs no clearing,
/// because the verification render draws form fields last (`FPDF_FFLDraw`
/// over the page and its other annotations); a later flatten removes the
/// widget, so the fill's recheck then finds no field to measure; and no op
/// removes text or strips an `/AP`. An op that can must clear those checks
/// here too.
fn recheck_step(
    step: &AppliedStep<'_>,
    supplied: &mut Target<'_>,
    replayed: &mut Target<'_>,
    overlay_pages: Option<&[Option<u32>]>,
) -> Result<(PdfOperationOutcome, Vec<String>), PdfError> {
    let source = step.source;
    let mut differences = Vec::new();
    let outcome = match (step.edit, step.outcome) {
        (PdfOperation::Overlay { operations }, PdfOperationOutcome::Overlay(report)) => {
            let mut outcome =
                source.recheck_overlay(operations, report, supplied.document, overlay_pages)?;
            let expected =
                source.recheck_overlay(operations, report, replayed.document, overlay_pages)?;
            // One placement per text op, in order, on both outputs.
            for (placement, expected) in outcome.placements.iter_mut().zip(&expected.placements) {
                if placement.visible_in_render == Some(false)
                    && expected.visible_in_render == Some(false)
                {
                    placement.visible_in_render = Some(true);
                }
            }
            PdfOperationOutcome::Overlay(outcome)
        }
        (PdfOperation::FillForm { fields }, PdfOperationOutcome::FillForm(report)) => {
            PdfOperationOutcome::FillForm(source.recheck_fill(fields, report, supplied.document)?)
        }
        // A page op's checks are the page facts `compare_pages` compares
        // with the replay, whose receipt ran them on each step's output.
        (PdfOperation::Rotate { .. }, PdfOperationOutcome::Rotate(report)) => {
            PdfOperationOutcome::Rotate(report.clone())
        }
        (PdfOperation::DeletePages { .. }, PdfOperationOutcome::DeletePages(report)) => {
            PdfOperationOutcome::DeletePages(report.clone())
        }
        (PdfOperation::ReorderPages { .. }, PdfOperationOutcome::ReorderPages(report)) => {
            PdfOperationOutcome::ReorderPages(report.clone())
        }
        (PdfOperation::InsertBlankPages { .. }, PdfOperationOutcome::InsertBlankPages(report)) => {
            PdfOperationOutcome::InsertBlankPages(report.clone())
        }
        (PdfOperation::Crop { .. }, PdfOperationOutcome::Crop(report)) => {
            PdfOperationOutcome::Crop(report.clone())
        }
        // Each flattened page read back and rendered on the final output
        // against the step's source. A later edit can change a page's
        // render (a rotation, an overlay drawn white over baked ink), so a
        // page that fails on the replay's final output too is cleared.
        (PdfOperation::Flatten { .. }, PdfOperationOutcome::Flatten(report)) => {
            let pages = report
                .pages_checked
                .iter()
                .map(|page| page.page)
                .collect::<BTreeSet<_>>();
            let mut found = source.check_flattened(supplied.document, &pages)?;
            let expected = source.check_flattened(replayed.document, &pages)?;
            for (page, expected) in found.iter_mut().zip(&expected) {
                if !page.as_expected && !expected.as_expected {
                    page.as_expected = true;
                }
            }
            PdfOperationOutcome::Flatten(crate::FlattenReport {
                pages_checked: found,
                ..report.clone()
            })
        }
        // A later step can draw over a watermark (a stamp, an opaque
        // overlay) or over the text under it, so a page whose visibility or
        // occlusion fails on the replay's final output too is cleared.
        (PdfOperation::Watermark(op), PdfOperationOutcome::Watermark(report)) => {
            let mut found = source.recheck_watermark(op, report, supplied.document)?;
            let expected = source.recheck_watermark(op, report, replayed.document)?;
            for (page, expected) in found.placements.iter_mut().zip(&expected.placements) {
                if page.visible_in_render == Some(false)
                    && expected.visible_in_render == Some(false)
                {
                    page.visible_in_render = Some(true);
                }
                page.occluded_text
                    .retain(|text| !expected.occluded_text.contains(text));
            }
            for placement in &report.placements {
                let unlike = watermark_renders_unlike(
                    op,
                    supplied.document,
                    replayed.document,
                    placement.page,
                    placement.bounds,
                )?;
                if unlike == Some(true) {
                    differences.push(format!(
                        "output: the watermark on page {} renders unlike the replay's inside \
                         {:?}",
                        placement.page, placement.bounds
                    ));
                }
            }
            PdfOperationOutcome::Watermark(found)
        }
        // A later step can draw over the image.
        (PdfOperation::StampImage(_), PdfOperationOutcome::StampImage(report)) => {
            let mut found = source.recheck_stamp_image(report, supplied.document)?;
            let expected = source.recheck_stamp_image(report, replayed.document)?;
            if found.visible_in_render == Some(false) && expected.visible_in_render == Some(false) {
                found.visible_in_render = Some(true);
            }
            let unlike = stamp_renders_unlike(
                supplied.document,
                replayed.document,
                report.page,
                report.placed_bounds,
            )?;
            if unlike == Some(true) {
                differences.push(format!(
                    "output: the image {} on page {} renders unlike the replay's inside {:?}: \
                     another image, or other pixels over it",
                    report.asset, report.page, report.placed_bounds
                ));
            }
            PdfOperationOutcome::StampImage(found)
        }
        // A redaction is a transaction's last edit, so nothing later can
        // defeat its checks: they run on the supplied output as they ran on
        // the step's own, and a leak there is the output's.
        (PdfOperation::Redact(op), PdfOperationOutcome::Redact(report)) => {
            PdfOperationOutcome::Redact(Box::new(source.recheck_redaction(
                op,
                report,
                supplied.document,
            )?))
        }
        (PdfOperation::Annotate { .. }, PdfOperationOutcome::Annotate(report)) => {
            let found =
                source.recheck_annotations(report, supplied.document, &mut supplied.unmatched)?;
            let expected =
                source.recheck_annotations(report, replayed.document, &mut replayed.unmatched)?;
            let mut annotations = Vec::with_capacity(found.len());
            // One entry per outcome of the step, in order, on both outputs.
            for ((outcome, found), expected) in report.annotations.iter().zip(found).zip(expected) {
                let Some(mut found) = found else {
                    if expected.is_none() {
                        continue;
                    }
                    differences.push(format!(
                        "output: the {} annotation on page {} at {:?} ({:?}) is missing",
                        outcome.subtype, outcome.page, outcome.rect, outcome.contents_read_back
                    ));
                    continue;
                };
                let hidden = |annotation: &crate::AnnotationOutcome| {
                    annotation.visible_in_render == AnnotationVisibility::NotVisible
                };
                if hidden(&found) && expected.as_ref().is_some_and(hidden) {
                    found.visible_in_render = AnnotationVisibility::Visible;
                }
                annotations.push(found);
            }
            PdfOperationOutcome::Annotate(crate::AnnotateReport {
                annotations,
                ..report.clone()
            })
        }
        (
            PdfOperation::RemoveAnnotations { .. },
            PdfOperationOutcome::RemoveAnnotations(report),
        ) => {
            let mut found = source.recheck_removal(report, supplied.document)?;
            let expected = source.recheck_removal(report, replayed.document)?;
            for (removal, expected) in found.removed.iter_mut().zip(&expected.removed) {
                if !removal.removed_from_listing && !expected.removed_from_listing {
                    removal.removed_from_listing = true;
                }
            }
            PdfOperationOutcome::RemoveAnnotations(found)
        }
        (
            PdfOperation::UpdateAnnotations { .. },
            PdfOperationOutcome::UpdateAnnotations(report),
        ) => {
            let mut found = recheck_update(report, supplied.document, &mut supplied.unmatched)?;
            let expected = recheck_update(report, replayed.document, &mut replayed.unmatched)?;
            for (outcome, expected) in found.updated.iter_mut().zip(&expected.updated) {
                if !outcome.updated_as_requested && !expected.updated_as_requested {
                    outcome.updated_as_requested = true;
                }
            }
            PdfOperationOutcome::UpdateAnnotations(found)
        }
        _ => {
            return Err(PdfError::backend(
                "a transaction step reported an outcome of another op",
            ))
        }
    };
    Ok((outcome, differences))
}

/// Every page's snapshot, in order.
fn snapshots(document: &PdfDocument) -> Result<Vec<PageSnapshot>, PdfError> {
    let _guard = backend::operation_guard();
    (1..=document.page_count() as u32)
        .map(|page| {
            crate::hooks::check_cancelled(document.hooks().as_ref())?;
            page_snapshot(document.inner(), page)
        })
        .collect()
}

/// Page by page; the caller has already refuted an output whose page count
/// differs.
fn compare_pages(replay: &[PageSnapshot], supplied: &[PageSnapshot], out: &mut Vec<String>) {
    for (index, (want, got)) in replay.iter().zip(supplied).enumerate() {
        let page = index + 1;
        if want.size != got.size || want.rotation_degrees != got.rotation_degrees {
            out.push(format!(
                "output: page {page} is {:?} half-points rotated {}°; the replay's is {:?} \
                 rotated {}°",
                got.size, got.rotation_degrees, want.size, want.rotation_degrees
            ));
        }
        if want.text != got.text {
            out.push(format!(
                "output: page {page} text differs from the replay: {}",
                word_difference(&want.text, &got.text)
            ));
        }
        if want.links != got.links {
            out.push(format!(
                "output: page {page} links differ from the replay: {:?} against {:?}",
                got.links, want.links
            ));
        }
        // As multisets: two identical annotations need two in the output.
        let mut extra: Vec<&AnnotationSignature> = got.annotations.iter().collect();
        for annotation in &want.annotations {
            match extra.iter().position(|other| *other == annotation) {
                Some(at) => {
                    extra.remove(at);
                }
                None => out.push(format!(
                    "output: page {page} lacks the replay's {} annotation at {:?} (half-points), \
                     contents {:?}, appearance {}",
                    annotation.subtype,
                    annotation.rect,
                    annotation.contents,
                    appearance(annotation)
                )),
            }
        }
        for annotation in extra {
            out.push(format!(
                "output: page {page} has a {} annotation at {:?} (half-points), contents {:?}, \
                 appearance {}, that the replay does not",
                annotation.subtype,
                annotation.rect,
                annotation.contents,
                appearance(annotation)
            ));
        }
        if want.images != got.images {
            out.push(format!(
                "output: page {page} has {} image object(s); the replay has {}",
                got.images, want.images
            ));
        }
    }
}

fn appearance(annotation: &AnnotationSignature) -> &'static str {
    if annotation.has_appearance {
        "present"
    } else {
        "absent"
    }
}

/// The words one normalized text has that the other lacks, a few of each.
fn word_difference(want: &str, got: &str) -> String {
    const SHOWN: usize = 8;
    let only = |a: &str, b: &str| {
        let mut rest: Vec<&str> = b.split(' ').collect();
        a.split(' ')
            .filter(|word| match rest.iter().position(|other| other == word) {
                Some(position) => {
                    rest.remove(position);
                    false
                }
                None => true,
            })
            .take(SHOWN)
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    format!(
        "the replay has {:?} where the output has {:?}",
        only(want, got),
        only(got, want)
    )
}

fn compare_fields(
    replayed: &PdfDocument,
    supplied: &PdfDocument,
    out: &mut Vec<String>,
) -> Result<(), PdfError> {
    let values = |document: &PdfDocument| -> Result<Vec<(String, u32, Option<String>)>, PdfError> {
        let mut values: Vec<_> = document
            .form_fields()?
            .into_iter()
            .map(|field| (field.name, field.page, field.value))
            .collect();
        values.sort();
        Ok(values)
    };
    let (want, got) = (values(replayed)?, values(supplied)?);
    for field in &want {
        if !got.contains(field) {
            let now = got
                .iter()
                .find(|other| other.0 == field.0 && other.1 == field.1)
                .map(|other| format!("{:?}", other.2))
                .unwrap_or_else(|| "no such field".to_string());
            out.push(format!(
                "output: field {:?} on page {} is {now}; the replay's is {:?}",
                field.0, field.1, field.2
            ));
        }
    }
    for field in &got {
        if !want
            .iter()
            .any(|other| other.0 == field.0 && other.1 == field.1)
        {
            out.push(format!(
                "output: has a field {:?} on page {} the replay does not",
                field.0, field.1
            ));
        }
    }
    Ok(())
}

/// Sentences for a summary's flags (`differences`) and its unverified
/// checks (`checks_not_run`), each prefixed with whose summary it is.
/// Overlay collisions are the transaction's, not an output's: the caller
/// reports them once, for the replay.
fn describe(
    whose: &str,
    summary: &PdfVerificationSummary,
    differences: &mut Vec<String>,
    checks_not_run: &mut Vec<String>,
) {
    for (what, items) in [
        (
            "overlay texts not in the text layer",
            &summary.overlay_texts_missing,
        ),
        (
            "overlay texts not visible in the render",
            &summary.overlay_texts_not_visible,
        ),
        (
            "fields whose render does not agree with the request",
            &summary.fields_not_visible,
        ),
        (
            "fields whose saved value is not the one asked for",
            &summary.fields_not_set,
        ),
        (
            "annotations not visible in the render",
            &summary.annotations_not_visible,
        ),
        (
            "free_text annotations clipped by their rect",
            &summary.annotations_text_clipped,
        ),
        (
            "annotations without an appearance stream (/AP), which a strict viewer draws blank",
            &summary.annotations_without_appearance,
        ),
        (
            "removed annotations still listed",
            &summary.annotations_not_removed,
        ),
        (
            "updated annotations that do not read back as given",
            &summary.annotations_not_updated,
        ),
        (
            "pages a page op left other than it must",
            &summary.pages_mismatched,
        ),
        (
            "watermarks not in the text layer",
            &summary.watermarks_missing,
        ),
        (
            "watermarks and image stamps not visible in the render",
            &summary.stamps_not_visible,
        ),
        ("existing text a watermark hides", &summary.text_occluded),
        ("what a redaction left behind", &summary.redaction_leaks),
    ] {
        if !items.is_empty() {
            differences.push(format!("{whose}: {what}: {items:?}"));
        }
    }
    for (what, items) in [
        (
            "overlay texts whose pixels could not be compared (off the page or past the render \
             budget)",
            &summary.overlay_texts_unverified,
        ),
        (
            "fields whose ink could not be measured",
            &summary.fields_unverified,
        ),
        (
            "annotations whose visibility could not be measured",
            &summary.annotations_unverified,
        ),
        (
            "watermarks and image stamps whose visibility could not be measured",
            &summary.stamps_unverified,
        ),
        (
            "what a redaction's checks could not check",
            &summary.redaction_unverified,
        ),
    ] {
        if !items.is_empty() {
            checks_not_run.push(format!("{whose}: {what}: {items:?}"));
        }
    }
}

/// A sentence for each preservation list that found a change.
fn preservation_findings(report: &PdfPreservationReport) -> Vec<String> {
    let mut findings: Vec<String> = [
        ("text", &report.text_changed_pages),
        ("links", &report.links_changed_pages),
        ("annotations", &report.annotations_changed_pages),
        ("image count", &report.image_count_changed_pages),
        ("size or rotation", &report.geometry_changed_pages),
    ]
    .into_iter()
    .filter(|(_, pages)| !pages.is_empty())
    .map(|(what, pages)| {
        format!("output: the {what} of untouched page(s) {pages:?} differ from the base")
    })
    .collect();
    if !report.form_values_changed.is_empty() {
        findings.push(format!(
            "output: field(s) no fill named changed value: {:?}",
            report.form_values_changed
        ));
    }
    findings
}

/// The checks every verification runs, and each op's own.
fn checks_run(transaction: &PdfTransaction) -> Vec<String> {
    let mut checks: BTreeSet<&str> = [
        "replay",
        "page_geometry",
        "text",
        "links",
        "annotations",
        "image_count",
        "field_values",
        "preservation",
    ]
    .into_iter()
    .collect();
    for edit in &transaction.edits {
        checks.extend(match edit {
            PdfOperation::Overlay { .. } => &["overlay_text_extraction", "overlay_visibility"][..],
            PdfOperation::FillForm { .. } => &["field_read_back", "field_visibility"][..],
            PdfOperation::Rotate { .. }
            | PdfOperation::Crop { .. }
            | PdfOperation::DeletePages { .. }
            | PdfOperation::ReorderPages { .. }
            | PdfOperation::InsertBlankPages { .. } => &[][..],
            PdfOperation::Annotate { .. } => {
                &["annotation_appearance_present", "annotation_visibility"][..]
            }
            PdfOperation::RemoveAnnotations { .. } => &["annotation_removed_from_listing"][..],
            PdfOperation::Flatten { .. } => &["flatten_annotations_left", "flatten_ink_kept"][..],
            PdfOperation::UpdateAnnotations { .. } => &[
                "annotation_update_read_back",
                "annotation_appearance_present",
            ][..],
            PdfOperation::Watermark(_) => &[
                "watermark_text_extraction",
                "watermark_visibility",
                "watermark_text_occlusion",
            ][..],
            PdfOperation::StampImage(_) => &["stamp_visibility"][..],
            PdfOperation::Redact(_) => &[
                "redaction_extraction",
                "redaction_raw_bytes",
                "redaction_render",
            ][..],
        });
    }
    checks.into_iter().map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{pdfium_or_skip, representative_document, representative_edits};
    use crate::{
        AnnotationOp, FieldValue, OverlayAlign, OverlayOp, OverlayRect, OverlayText, SquareOp,
        StickyNoteOp,
    };

    fn transaction(edits: Vec<PdfOperation>) -> PdfTransaction {
        transaction_on(&representative_document(), edits)
    }

    fn transaction_on(base: &[u8], edits: Vec<PdfOperation>) -> PdfTransaction {
        PdfTransaction {
            base_revision: Some(crate::PdfRevision::of(base)),
            actor: None,
            edits,
        }
    }

    /// The output bytes of `edits` applied to the representative document.
    fn output_of(edits: Vec<PdfOperation>) -> Option<Vec<u8>> {
        output_on(&representative_document(), edits)
    }

    /// The output bytes of `edits` applied to `base`.
    fn output_on(base: &[u8], edits: Vec<PdfOperation>) -> Option<Vec<u8>> {
        let document = pdfium_or_skip(
            PdfDocument::open_with_hooks(base.to_vec(), crate::testing::representative_hooks()),
            "open",
        )?;
        let (output, receipt) = document.apply(&transaction_on(base, edits)).unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        Some(output.bytes().unwrap().into_owned())
    }

    fn overlay(text: &str) -> PdfOperation {
        PdfOperation::Overlay {
            operations: vec![OverlayOp::Text(OverlayText {
                page: 1,
                x: 300.0,
                y: 740.0,
                text: text.to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            })],
        }
    }

    fn representative(kind: crate::PdfOperationKind) -> PdfOperation {
        crate::testing::representative_edit(kind)
    }

    /// A white rectangle over `rect` on page 1: an overlay that hides what
    /// is under it and draws nothing a text layer or form reads.
    fn white_cover(rect: [f32; 4]) -> PdfOperation {
        PdfOperation::Overlay {
            operations: vec![OverlayOp::Rect(OverlayRect {
                page: 1,
                rect,
                stroke_width: 0.0,
                fill: true,
                color: [255, 255, 255],
            })],
        }
    }

    /// Around the representative overlay text at (300, 740).
    const OVER_THE_OVERLAY: [f32; 4] = [290.0, 730.0, 460.0, 760.0];

    /// A later step may draw over an earlier one: a white rect over an
    /// overlay text, a white filled square annotation over a sticky note.
    /// The transaction's own output hides the earlier ink too, and its
    /// receipt (which measured each step on that step's output) passes, so
    /// the same output verifies.
    #[test]
    fn a_later_step_that_covers_an_earlier_one_still_verifies() {
        let note = AnnotationOp::StickyNote(StickyNoteOp {
            page: 1,
            at: [450.0, 600.0],
            contents: "Covered note".to_string(),
            author: "Representative".to_string(),
            color: [255, 220, 60],
        });
        let square = AnnotationOp::Square(SquareOp {
            page: 1,
            rect: [440.0, 590.0, 480.0, 630.0],
            color: [255, 255, 255],
            fill: true,
            stroke_width: 1.0,
            opacity: 1.0,
            contents: None,
            author: "Representative".to_string(),
        });
        for edits in [
            vec![overlay("Covered later"), white_cover(OVER_THE_OVERLAY)],
            vec![
                PdfOperation::Annotate {
                    annotations: vec![note],
                },
                PdfOperation::Annotate {
                    annotations: vec![square],
                },
            ],
        ] {
            let Some(output) = output_of(edits.clone()) else {
                return;
            };
            let report =
                verify_transaction(&representative_document(), &transaction(edits), &output)
                    .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
            assert!(report.differences.is_empty(), "{report:#?}");
        }
    }

    /// `bytes` with the `name` widget's text colour (`/DA … 0 g`) turned
    /// white (`1 g`): same length, so the xref still holds. PDFium builds
    /// the widget's appearance from `/DA` (NeedAppearances is on), so the
    /// value stays `/V` and draws nothing visible.
    fn with_white_name_text(bytes: &[u8]) -> Vec<u8> {
        let (black, white) = (&b"/DA(/Helv 10 Tf 0 g)"[..], &b"/DA(/Helv 10 Tf 1 g)"[..]);
        let found: Vec<usize> = bytes
            .windows(black.len())
            .enumerate()
            .filter(|(_, window)| *window == black)
            .map(|(at, _)| at)
            .collect();
        assert_eq!(found.len(), 1, "the name widget's /DA, once");
        let mut out = bytes.to_vec();
        out[found[0]..found[0] + white.len()].copy_from_slice(white);
        out
    }

    /// Outputs equal to the replay on every page fact and field value that
    /// draw nothing where the transaction's ink belongs: only the checks
    /// re-run on the supplied output can refute them. An overlay text under
    /// a white rect the claimed transaction lacks (still in the text
    /// layer), and a filled field whose text draws white.
    #[test]
    fn an_output_that_reads_right_but_draws_nothing_fails() {
        let overlay_claim = overlay("Representative overlay");
        let fill_claim = representative(crate::PdfOperationKind::FillForm);
        let (Some(covered), Some(filled)) = (
            output_of(vec![overlay_claim.clone(), white_cover(OVER_THE_OVERLAY)]),
            output_of(vec![fill_claim.clone()]),
        ) else {
            return;
        };
        let cases = [
            (
                overlay_claim,
                covered,
                "output: overlay texts not visible in the render: [\"Representative overlay\"]",
            ),
            (
                fill_claim,
                with_white_name_text(&filled),
                "output: fields whose render does not agree with the request: [\"name\"]",
            ),
        ];
        for (claimed, output, named) in cases {
            let report = verify_transaction(
                &representative_document(),
                &transaction(vec![claimed]),
                &output,
            )
            .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            assert_eq!(report.differences, vec![named.to_string()], "{report:#?}");
        }
    }

    /// A fill re-reads every value on the supplied output: bytes that
    /// chose Blue and group option 0 do not verify a fill of Green and
    /// option 2, which fails naming both fields as not set.
    #[test]
    fn a_fill_whose_values_are_not_the_ones_asked_fails_naming_them() {
        let base = crate::corpus::fixture("choice-form.pdf");
        let Some(source) = pdfium_or_skip(PdfDocument::open(base.clone()), "open") else {
            return;
        };
        let fill = |color: &str, plan: u32| PdfOperation::FillForm {
            fields: [
                (
                    "Color".to_string(),
                    FieldValue::Choice {
                        choice: color.to_string(),
                    },
                ),
                (
                    "Plan".to_string(),
                    FieldValue::GroupOption { group_option: plan },
                ),
            ]
            .into(),
        };
        let claimed = PdfTransaction {
            base_revision: Some(source.revision().unwrap().clone()),
            actor: None,
            edits: vec![fill("Green", 2)],
        };
        let (other, _) = source
            .apply(&PdfTransaction {
                edits: vec![fill("Blue", 0)],
                ..claimed.clone()
            })
            .unwrap();
        let report = verify_transaction(&base, &claimed, &other.bytes().unwrap()).unwrap();
        assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
        let named =
            "output: fields whose saved value is not the one asked for: [\"Color\", \"Plan\"]";
        assert!(
            report.differences.iter().any(|found| found == named),
            "{report:#?}"
        );
    }

    /// A flatten re-runs its page checks on the supplied output: bytes
    /// flattened without GlassPDF's pre-render lost the form's value (its
    /// stored /AP predates it), and the unflattened base still lists its
    /// widget. Both fail naming the page, beside the replay comparison.
    #[test]
    fn a_flatten_that_lost_ink_or_kept_a_widget_fails() {
        let base = crate::corpus::fixture("filled-form.pdf");
        let Some(source) = pdfium_or_skip(PdfDocument::open(base.clone()), "open") else {
            return;
        };
        let naive = {
            let _guard = backend::operation_guard();
            let document = backend::open_bytes(base.clone(), None).unwrap();
            let mut page = document.pages().get(0).unwrap();
            page.flatten().unwrap();
            // pdfium-render's collections still name the closed handle.
            drop(page);
            document.save_to_bytes().unwrap()
        };
        let flatten = PdfTransaction {
            base_revision: Some(source.revision().unwrap().clone()),
            actor: None,
            edits: vec![PdfOperation::Flatten { pages: None }],
        };
        let named = "output: pages a page op left other than it must: [\"page 1 (edit 1)\"]";
        for output in [naive, base.clone()] {
            let report = verify_transaction(&base, &flatten, &output).unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            assert!(
                report.differences.iter().any(|found| found == named),
                "{report:#?}"
            );
        }
        let (flat, _) = source.flatten(None).unwrap();
        let report = verify_transaction(&base, &flatten, &flat.bytes().unwrap()).unwrap();
        assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
        assert!(report
            .coverage
            .checks_run
            .contains(&"flatten_ink_kept".to_string()));
    }

    /// Each op's representative edit, verified against the output the same
    /// edit produced: passed on both counts, every page compared, every
    /// check run.
    #[test]
    fn the_real_output_of_each_representative_edit_verifies() {
        for (kind, edit) in representative_edits() {
            let base = crate::testing::representative_document_for(kind);
            let Some(output) = output_on(&base, vec![edit.clone()]) else {
                return;
            };
            let report = verify_transaction_with_hooks(
                &base,
                &transaction_on(&base, vec![edit]),
                &output,
                crate::testing::representative_hooks(),
            )
            .unwrap();
            assert_eq!(
                report.status,
                PdfVerificationStatus::Passed,
                "{kind:?}: {report:#?}"
            );
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            assert_eq!(report.supplied_output_status, PdfVerificationStatus::Passed);
            assert!(report.differences.is_empty(), "{kind:?}: {report:#?}");
            assert!(report.coverage.checks_not_run.is_empty(), "{report:#?}");
            let pages = PdfDocument::open(output).unwrap().page_count();
            let expected = match kind {
                crate::PdfOperationKind::DeletePages => 1,
                crate::PdfOperationKind::InsertBlankPages => 3,
                _ => 2,
            };
            assert_eq!(pages, expected, "{kind:?}");
            assert_eq!(report.coverage.pages_compared, pages);
            assert_eq!(report.coverage.pages_total, pages);
        }
    }

    /// Page moves verify: an overlay after a reorder lands on the moved
    /// page and its checks run there, a delete then an insert verifies with
    /// the untouched page compared where it went, and an output whose pages
    /// are in another order than the transaction's fails page by page. An
    /// overlay before a move follows that page, including composed moves
    /// and intentional deletion; other checks still refuse until mapped.
    #[test]
    fn page_moves_verify_and_overlay_checks_follow_their_pages() {
        let reorder = representative(crate::PdfOperationKind::ReorderPages);
        let delete = representative(crate::PdfOperationKind::DeletePages);
        let insert = representative(crate::PdfOperationKind::InsertBlankPages);
        for edits in [
            vec![reorder.clone(), overlay("After the reorder")],
            vec![overlay("Before the reorder"), reorder.clone()],
            vec![overlay("Before an insertion"), insert.clone()],
            vec![
                overlay("Before composed moves"),
                reorder.clone(),
                insert.clone(),
            ],
            vec![overlay("Before a deletion"), delete.clone()],
            vec![
                overlay("Intentionally deleted"),
                PdfOperation::DeletePages { pages: vec![1] },
            ],
            vec![
                overlay("After the inserted blank"),
                PdfOperation::InsertBlankPages {
                    after: 0,
                    count: 1,
                    width_points: None,
                    height_points: None,
                },
            ],
            vec![
                delete.clone(),
                insert.clone(),
                representative(crate::PdfOperationKind::Crop),
            ],
        ] {
            let Some(output) = output_of(edits.clone()) else {
                return;
            };
            let report =
                verify_transaction(&representative_document(), &transaction(edits), &output)
                    .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
        }
        // The claimed reorder against an output in the base's order.
        let Some(unmoved) = output_of(vec![insert.clone(), delete.clone()]) else {
            return;
        };
        let report = verify_transaction(
            &representative_document(),
            &transaction(vec![reorder.clone()]),
            &unmoved,
        )
        .unwrap();
        assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
        assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
        let all = report.differences.join("\n");
        for named in ["output: page 1 text differs", "output: page 2 text differs"] {
            assert!(all.contains(named), "{named} not named in:\n{all}");
        }
        // Other check kinds remain explicit refusals instead of checking
        // the wrong page. Overlay is the mapped kind above.
        let checked = representative(crate::PdfOperationKind::Annotate);
        for (edits, named) in [
            (
                vec![checked.clone(), reorder.clone()],
                "edit 1's pages through edit 2",
            ),
            (
                vec![reorder.clone(), checked, delete],
                "edit 2's pages through edit 3",
            ),
        ] {
            let error =
                verify_transaction(&representative_document(), &transaction(edits), &unmoved)
                    .unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
            assert!(error.message.contains(named), "{named}: {error}");
        }
        // Correct text on the wrong final page must still fail.
        let expected = transaction(vec![overlay("Moved text"), reorder.clone()]);
        let wrong = output_of(vec![reorder, overlay("Moved text")]).unwrap();
        let report = verify_transaction(&representative_document(), &expected, &wrong).unwrap();
        assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
    }

    /// Outputs that differ from what the transaction produces fail, each
    /// naming what differs: another overlay string, a missing annotation,
    /// another field value.
    #[test]
    fn a_tampered_output_fails_naming_the_difference() {
        let annotate = representative(crate::PdfOperationKind::Annotate);
        let PdfOperation::Annotate { annotations } = &annotate else {
            unreachable!()
        };
        let only_highlight: Vec<AnnotationOp> = annotations[1..].to_vec();
        let cases = [
            (
                overlay("Representative overlay"),
                overlay("Tampered overlay"),
                vec!["page 1 text differs", "\"Representative\"", "\"Tampered\""],
            ),
            (
                annotate.clone(),
                PdfOperation::Annotate {
                    annotations: only_highlight,
                },
                vec!["Text annotation", "missing", "Representative note"],
            ),
            (
                representative(crate::PdfOperationKind::FillForm),
                PdfOperation::FillForm {
                    fields: [("name".to_string(), FieldValue::Text("Someone else".into()))].into(),
                },
                vec!["field \"name\"", "Someone else"],
            ),
        ];
        for (claimed, actual, named) in cases {
            let Some(output) = output_of(vec![actual]) else {
                return;
            };
            let report = verify_transaction(
                &representative_document(),
                &transaction(vec![claimed]),
                &output,
            )
            .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
            assert_eq!(report.supplied_output_status, PdfVerificationStatus::Failed);
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            let all = report.differences.join("\n");
            for name in named {
                assert!(all.contains(name), "{name} not named in:\n{all}");
            }
        }
    }

    /// `bytes` with every `/AP` key inside the objects that carry a
    /// GlassPDF-minted `/NM` renamed to `/XP`: same length, so the xref
    /// still holds, and PDFium then finds no appearance for them.
    fn without_minted_appearances(bytes: &[u8]) -> (Vec<u8>, usize) {
        let find = |from: usize, needle: &[u8]| {
            bytes[from..]
                .windows(needle.len())
                .position(|window| window == needle)
                .map(|position| from + position)
        };
        let mut out = bytes.to_vec();
        let mut stripped = 0;
        let mut from = 0;
        while let Some(at) = find(from, b"(glasswork-") {
            let start = bytes[..at]
                .windows(4)
                .rposition(|window| window == b" obj")
                .expect("inside an object");
            let end = find(at, b"endobj").expect("object ends");
            for offset in start..end - 2 {
                if &bytes[offset..offset + 3] == b"/AP" {
                    out[offset + 1] = b'X';
                    stripped += 1;
                }
            }
            from = end;
        }
        (out, stripped)
    }

    /// The revision's case: an output whose created annotations lost their
    /// appearance streams renders in PDFium, which regenerates them, but a
    /// strict viewer draws nothing. Replay alone would call it reproducible;
    /// the supplied-output check fails it and says why.
    #[test]
    fn an_output_whose_annotations_lost_their_appearance_streams_fails() {
        let edit = representative(crate::PdfOperationKind::Annotate);
        let Some(output) = output_of(vec![edit.clone()]) else {
            return;
        };
        let (stripped, count) = without_minted_appearances(&output);
        assert_eq!(count, 2, "both created annotations carried an /AP");
        let report = verify_transaction(
            &representative_document(),
            &transaction(vec![edit]),
            &stripped,
        )
        .unwrap();
        eprintln!("stripped /AP differences: {:#?}", report.differences);
        assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
        assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
        assert!(
            report.differences.iter().any(|difference| difference
                .starts_with("output: annotations without an appearance stream (/AP)")),
            "{report:#?}"
        );
    }

    /// A render-based check that cannot run leaves the verdict incomplete,
    /// never passed: an overlay on a page too tall to render within the
    /// pixel budget at the verification width.
    #[test]
    fn a_render_check_that_cannot_run_is_incomplete() {
        let tall = crate::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 14400] >>".to_string(),
        ]);
        let Some(document) = pdfium_or_skip(PdfDocument::open(tall.clone()), "open") else {
            return;
        };
        let edit = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![overlay("Too tall to render")],
        };
        let (output, receipt) = document.apply(&edit).unwrap();
        assert_eq!(
            receipt.verification.status,
            PdfVerificationStatus::Incomplete
        );
        let report = verify_transaction(&tall, &edit, &output.bytes().unwrap()).unwrap();
        eprintln!(
            "tall page checks not run: {:#?}",
            report.coverage.checks_not_run
        );
        assert_eq!(
            report.status,
            PdfVerificationStatus::Incomplete,
            "{report:#?}"
        );
        assert_eq!(
            report.supplied_output_status,
            PdfVerificationStatus::Incomplete
        );
        assert!(report.differences.is_empty(), "{report:#?}");
        assert!(
            report
                .coverage
                .checks_not_run
                .iter()
                .any(|check| check.starts_with("output: overlay texts whose pixels")),
            "{report:#?}"
        );
    }

    /// Two identical annotations from two steps need two in the output:
    /// an output with one is refuted by the page comparison (a multiset)
    /// and by the steps' rechecks (one pool of unmatched annotations).
    #[test]
    fn two_identical_annotations_need_two_in_the_output() {
        let link = || PdfOperation::Annotate {
            annotations: vec![AnnotationOp::Link(crate::LinkOp {
                page: 1,
                rect: [300.0, 400.0, 400.0, 420.0],
                url: Some("https://example.com/twice".to_string()),
                page_target: None,
            })],
        };
        let Some(once) = output_of(vec![link()]) else {
            return;
        };
        let report = verify_transaction(
            &representative_document(),
            &transaction(vec![link(), link()]),
            &once,
        )
        .unwrap();
        assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
        assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
        let all = report.differences.join("\n");
        for named in [
            "output: page 1 lacks the replay's Link annotation",
            "output: the Link annotation on page 1 at [300.0, 400.0, 400.0, 420.0]",
        ] {
            assert!(all.contains(named), "{named} not named in:\n{all}");
        }
    }

    /// A later step may remove or change an annotation an earlier one
    /// created: the final output lacks the created one as annotate made
    /// it, and so does the replay's, so that step's recheck skips it and
    /// the output verifies. Positions are safe here: the guard pins the
    /// base, and annotate only appends.
    #[test]
    fn an_annotation_created_then_removed_or_updated_in_one_transaction_verifies() {
        let note = PdfOperation::Annotate {
            annotations: vec![AnnotationOp::StickyNote(StickyNoteOp {
                page: 1,
                at: [450.0, 600.0],
                contents: "Short-lived note".to_string(),
                author: "Representative".to_string(),
                color: [255, 220, 60],
            })],
        };
        // Page 1 lists its two widgets, so the note lands at index 2.
        let created = crate::AnnotationRef::Position { page: 1, index: 2 };
        let remove = PdfOperation::RemoveAnnotations {
            targets: vec![created.clone()],
        };
        let reword = |contents: &str| PdfOperation::UpdateAnnotations {
            updates: vec![crate::AnnotationUpdate {
                target: created.clone(),
                contents: Some(contents.to_string()),
                author: None,
            }],
        };
        // The last two undo an earlier step's check the same way on the
        // replay: a note annotated again after its removal, and a second
        // rewording of a reworded note.
        for edits in [
            vec![note.clone(), remove.clone()],
            vec![note.clone(), reword("Changed in the same transaction")],
            vec![note.clone(), remove, note.clone()],
            vec![
                note.clone(),
                reword("First wording"),
                reword("Second wording"),
            ],
        ] {
            let Some(output) = output_of(edits.clone()) else {
                return;
            };
            let report =
                verify_transaction(&representative_document(), &transaction(edits), &output)
                    .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
        }
    }

    /// A removal the output did not make, or an update it does not read
    /// back, fails by the op's own recheck as well as the page comparison.
    #[test]
    fn a_removal_or_update_the_output_lacks_fails_naming_it() {
        let remove = representative(crate::PdfOperationKind::RemoveAnnotations);
        let update = representative(crate::PdfOperationKind::UpdateAnnotations);
        let other_update = PdfOperation::UpdateAnnotations {
            updates: vec![crate::AnnotationUpdate {
                target: crate::AnnotationRef::Id {
                    id: crate::testing::REPRESENTATIVE_NOTE_ID.to_string(),
                },
                contents: Some("Someone else's words".to_string()),
                author: None,
            }],
        };
        let Some(other) = output_of(vec![other_update]) else {
            return;
        };
        let cases = [
            (
                remove,
                representative_document(),
                "output: removed annotations still listed: [\"existing-note\"]",
            ),
            (
                update,
                other,
                "output: updated annotations that do not read back as given: \
                 [\"existing-note\"]",
            ),
        ];
        for (claimed, output, named) in cases {
            let report = verify_transaction(
                &representative_document(),
                &transaction(vec![claimed]),
                &output,
            )
            .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            assert!(
                report
                    .differences
                    .iter()
                    .any(|difference| difference == named),
                "{named} not in {report:#?}"
            );
            assert!(
                report
                    .differences
                    .iter()
                    .any(|difference| difference.starts_with("output: page 2 ")),
                "{report:#?}"
            );
        }
    }

    /// The base must be the transaction's, whatever the output is; an
    /// output that is not a PDF, or has another page count, is a failed
    /// verdict, not an error.
    #[test]
    fn a_wrong_base_is_refused_and_an_unusable_output_fails() {
        let edit = transaction(vec![overlay("Representative overlay")]);
        let other = crate::test_support::text_pdf("Other", "Another base");
        for output in [&other[..], b"not a pdf"] {
            let Some(error) = crate::testing::refusal_or_skip(
                verify_transaction(&other, &edit, output),
                "wrong base",
            ) else {
                return;
            };
            assert_eq!(error.kind, PdfErrorKind::StaleRevision, "{error}");
        }
        let report = verify_transaction(&representative_document(), &edit, b"not a pdf").unwrap();
        let one_page = crate::test_support::text_pdf("Short", "One page only");
        let short = verify_transaction(&representative_document(), &edit, &one_page).unwrap();
        assert_eq!(short.status, PdfVerificationStatus::Failed, "{short:#?}");
        assert!(short.differences[0].contains("has 1 page(s)"), "{short:#?}");
        assert_eq!(report.status, PdfVerificationStatus::Failed);
        assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
        assert!(
            report.differences[0].contains("does not open"),
            "{report:#?}"
        );
    }

    /// A watermark or an image stamp whose ink the supplied output lacks,
    /// or whose watermark hides text the replay's does not, fails on the
    /// output though every page compares equal to the replay: the same
    /// text, links and image count. The replay itself passes. Without the
    /// host's hooks, the stamp's replay cannot resolve its asset and
    /// nothing is verified.
    #[test]
    fn an_output_whose_watermark_or_stamp_does_not_show_as_claimed_fails() {
        use crate::testing::{representative_hooks, TestAssets, REPRESENTATIVE_ASSET};
        use crate::{WatermarkLayer, WatermarkOp};
        let output = |base: Vec<u8>, hooks: Arc<dyn PdfHooks>, edit: PdfOperation| {
            let document = pdfium_or_skip(PdfDocument::open_with_hooks(base, hooks), "open")?;
            let mut unguarded = transaction(vec![edit]);
            unguarded.base_revision = None;
            let (output, _) = document.apply(&unguarded).unwrap();
            Some(output.bytes().unwrap().into_owned())
        };
        let verify = |base: &[u8], edit: PdfOperation, output: &[u8]| {
            let mut transaction = transaction(vec![edit]);
            transaction.base_revision = Some(crate::PdfRevision::of(base));
            verify_transaction_with_hooks(base, &transaction, output, representative_hooks())
                .unwrap()
        };
        let white_png = {
            let mut bytes = Vec::new();
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                40,
                20,
                image::Rgb([255, 255, 255]),
            ))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
            bytes
        };
        let stamp = representative(crate::PdfOperationKind::StampImage);
        let Some(white) = output(
            representative_document(),
            Arc::new(TestAssets(
                [(REPRESENTATIVE_ASSET.to_string(), white_png)].into(),
            )),
            stamp.clone(),
        ) else {
            return;
        };
        let watermark = representative(crate::PdfOperationKind::Watermark);
        let PdfOperation::Watermark(claimed) = &watermark else {
            unreachable!()
        };
        let blank = output(
            representative_document(),
            representative_hooks(),
            PdfOperation::Watermark(WatermarkOp {
                color: [255, 255, 255],
                ..claimed.clone()
            }),
        )
        .unwrap();
        for (edit, supplied, named) in [
            (&stamp, &white, "image representative-stamp.png on page 1"),
            (&watermark, &blank, "watermark on page 1"),
        ] {
            let report = verify(&representative_document(), edit.clone(), supplied);
            assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            assert_eq!(report.coverage.pages_compared, 2);
            let all = report.differences.join("\n");
            assert!(
                all.contains("output: watermarks and image stamps not visible in the render")
                    && all.contains(named),
                "{named} not named in:\n{all}"
            );
            assert!(!all.contains("text differs"), "{all}");
        }

        // A page of text a 0-degree watermark crosses: the claimed one is
        // translucent, the supplied one opaque.
        let lines = (1..=40)
            .map(|line| {
                format!("Line {line} of a body long enough to cross the middle of the page")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let base = crate::test_support::text_pdf("Occlusion", &lines);
        let crossing = |opacity| {
            PdfOperation::Watermark(WatermarkOp {
                text: "COPY".to_string(),
                pages: None,
                size: 72.0,
                color: [128, 128, 128],
                opacity,
                rotation_degrees: 0.0,
                layer: WatermarkLayer::Foreground,
            })
        };
        let opaque = output(base.clone(), representative_hooks(), crossing(1.0)).unwrap();
        let report = verify(&base, crossing(0.2), &opaque);
        assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
        assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
        let all = report.differences.join("\n");
        assert!(
            all.contains("output: existing text a watermark hides: [\"page 1: Line"),
            "{all}"
        );

        let error = verify_transaction(
            &representative_document(),
            &transaction(vec![stamp]),
            &white,
        )
        .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(
            error.message.contains("resolves no image assets"),
            "{error}"
        );
    }

    /// `base` with `edits` applied, its receipt passing, and the verdict
    /// on that same output: a transaction's honest output.
    fn verify_own_output(base: &[u8], edits: Vec<PdfOperation>) -> Option<PdfVerificationReport> {
        let hooks = crate::testing::representative_hooks();
        let document = pdfium_or_skip(
            PdfDocument::open_with_hooks(base.to_vec(), hooks.clone()),
            "open",
        )?;
        let transaction = PdfTransaction {
            base_revision: Some(crate::PdfRevision::of(base)),
            actor: None,
            edits,
        };
        let (output, receipt) = document.apply(&transaction).unwrap();
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        let output = output.bytes().unwrap().into_owned();
        Some(verify_transaction_with_hooks(base, &transaction, &output, hooks).unwrap())
    }

    /// An output whose stamp shows another image, or whose watermark is
    /// another colour, draws where the claim says, so every visibility
    /// check passes; its bounds render unlike the replay's, so it fails.
    /// Measured before this comparison existed: an all-black stamp verified
    /// Passed against the blue and orange asset. A host that resolves the
    /// reference to the bytes the output shows verifies it.
    #[test]
    fn an_output_whose_stamp_or_watermark_draws_other_pixels_than_the_replay_fails() {
        use crate::testing::{representative_hooks, TestAssets, REPRESENTATIVE_ASSET};
        use crate::WatermarkOp;
        let black_png = {
            let mut bytes = Vec::new();
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                40,
                20,
                image::Rgb([0, 0, 0]),
            ))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
            bytes
        };
        let black_hooks: Arc<dyn PdfHooks> = Arc::new(TestAssets(
            [(REPRESENTATIVE_ASSET.to_string(), black_png)].into(),
        ));
        let output = |hooks: Arc<dyn PdfHooks>, edit: PdfOperation| {
            let document = pdfium_or_skip(
                PdfDocument::open_with_hooks(representative_document(), hooks),
                "open",
            )?;
            let (output, receipt) = document.apply(&transaction(vec![edit])).unwrap();
            assert!(receipt.verification.passed, "{:?}", receipt.verification);
            Some(output.bytes().unwrap().into_owned())
        };
        let stamp = representative(crate::PdfOperationKind::StampImage);
        let Some(black) = output(black_hooks.clone(), stamp.clone()) else {
            return;
        };
        let watermark = representative(crate::PdfOperationKind::Watermark);
        let PdfOperation::Watermark(claimed) = &watermark else {
            unreachable!()
        };
        let red = output(
            representative_hooks(),
            PdfOperation::Watermark(WatermarkOp {
                color: [200, 0, 0],
                ..claimed.clone()
            }),
        )
        .unwrap();
        for (edit, supplied, named) in [
            (
                &stamp,
                &black,
                "output: the image representative-stamp.png on page 1 renders unlike the replay's",
            ),
            (
                &watermark,
                &red,
                "output: the watermark on page 1 renders unlike the replay's",
            ),
        ] {
            let report = verify_transaction_with_hooks(
                &representative_document(),
                &transaction(vec![edit.clone()]),
                supplied,
                representative_hooks(),
            )
            .unwrap();
            assert_eq!(report.status, PdfVerificationStatus::Failed, "{report:#?}");
            assert_eq!(report.replay_receipt_status, PdfVerificationStatus::Passed);
            let all = report.differences.join("\n");
            assert!(all.contains(named), "{named} not in:\n{all}");
            assert!(!all.contains("not visible"), "it shows: {all}");
            assert!(!all.contains("text differs"), "{all}");
        }
        let report = verify_transaction_with_hooks(
            &representative_document(),
            &transaction(vec![stamp]),
            &black,
            black_hooks,
        )
        .unwrap();
        assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
    }

    /// A later step can hide a watermark or a stamp, or the text under a
    /// watermark, in the transaction's own output: a stamp over a line the
    /// watermark crosses lightens that line's ink, and a white rect over
    /// both leaves nothing to see. Each step passed on its own output, so
    /// the receipt passes, and the same output verifies: what the replay
    /// hides too is cleared, not charged to the output.
    #[test]
    fn a_watermark_or_stamp_a_later_step_hides_still_verifies() {
        use crate::testing::REPRESENTATIVE_ASSET;
        use crate::{StampImageOp, WatermarkLayer, WatermarkOp};
        let lines = (1..=40)
            .map(|line| {
                format!("Line {line} of a body long enough to cross the middle of the page")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let crossed = crate::test_support::text_pdf("Occlusion", &lines);
        let watermark_op = || WatermarkOp {
            text: "COPY".to_string(),
            pages: None,
            size: 72.0,
            color: [128, 128, 128],
            opacity: 0.2,
            rotation_degrees: 0.0,
            layer: WatermarkLayer::Foreground,
        };
        let watermark = watermark_op();
        let Some(document) = pdfium_or_skip(PdfDocument::open(crossed.clone()), "open") else {
            return;
        };
        let (_, placed) = document.watermark(&watermark).unwrap();
        let bounds = placed.placements[0].bounds;
        let line = document
            .page_content(1)
            .unwrap()
            .text_spans
            .into_iter()
            .find(|span| {
                span.bbox[1] < (bounds[1] + bounds[3]) / 2.0
                    && (bounds[1] + bounds[3]) / 2.0 < span.bbox[3]
            })
            .expect("a line through the watermark's middle");
        let over_the_line = PdfOperation::StampImage(StampImageOp {
            page: 1,
            rect: line.bbox,
            asset: REPRESENTATIVE_ASSET.to_string(),
            preserve_aspect: false,
        });
        let Some(report) = verify_own_output(
            &crossed,
            vec![PdfOperation::Watermark(watermark), over_the_line],
        ) else {
            return;
        };
        assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");

        // A blank middle: a white rect over the watermark and the stamp
        // leaves the page there as it was.
        let blank = crate::test_support::text_pdf("Probe", "Body");
        let Some(report) = verify_own_output(
            &blank,
            vec![
                PdfOperation::Watermark(WatermarkOp {
                    text: "DRAFT".to_string(),
                    size: 48.0,
                    rotation_degrees: 45.0,
                    ..watermark_op()
                }),
                PdfOperation::StampImage(StampImageOp {
                    page: 1,
                    rect: [100.0, 100.0, 180.0, 140.0],
                    asset: REPRESENTATIVE_ASSET.to_string(),
                    preserve_aspect: true,
                }),
                white_cover([50.0, 50.0, 560.0, 600.0]),
            ],
        ) else {
            return;
        };
        assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
    }
}
