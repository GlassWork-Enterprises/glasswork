use super::*;
use crate::preservation::{half_points, AnnotationSignature};

// ---------------------------------------------------------------------------
// Removing and updating existing annotations
// ---------------------------------------------------------------------------
//
// The annotations GlassPDF creates, and those other writers left, are
// addressed by `/NM` or by page and `/Annots` position, resolved against the
// source before anything changes, and checked on the saved bytes: a removed
// annotation must be gone from the listing, an update must read back.
//
// Removal takes the `/Annots` entry out of the page and saves with
// `FPDF_SaveAsCopy`. Measured 2026-09-29 with the local PDFium
// (`a_removed_annotation_leaves_the_saved_bytes`): the saved file no longer
// carries the removed dictionary or its `/Contents`, a note and its pop-up
// alike. That is this PDFium's rewrite, observed, not a redaction promise:
// nothing under the annotation changes, and nothing else is checked. A
// markup annotation's `/Popup` goes with it; a reply (`/IRT`) to it stays,
// as its own annotation.

/// Which existing annotation an edit addresses: its `/NM` id, as
/// `annotations` lists it, or its 1-based page and 0-based position in that
/// page's `/Annots`. A position shifts when annotations are removed or
/// pages move, so a transaction takes one only with `base_revision` and
/// never after an edit that removes annotations or deletes, reorders or
/// inserts pages.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(
    untagged,
    deny_unknown_fields,
    expecting = "an annotation target: {\"id\": \"<its /NM>\"} or {\"page\": <1-based>, \"index\": <0-based /Annots position>}, and no other field"
)]
pub enum AnnotationRef {
    Id {
        id: String,
    },
    Position {
        #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
        page: u32,
        index: usize,
    },
}

/// New metadata for one existing annotation; what is absent is kept. Only
/// `/Contents` and the author (`/T`) change, and `/M` is stamped. Colour is
/// not offered: PDFium refuses to recolour an annotation that has an
/// appearance stream, so remove it and annotate again.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct AnnotationUpdate {
    pub target: AnnotationRef,
    /// The comment text. An empty string clears it. Refused for a
    /// `/FreeText` or a GlassPDF `free_text`, whose text is drawn into the
    /// appearance (remove it and create a new one), and for another
    /// writer's stamp, which may draw it.
    pub contents: Option<String>,
    /// The author, `/T`.
    pub author: Option<String>,
}

/// One removed annotation, measured on the saved bytes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AnnotationRemoval {
    pub target: AnnotationRef,
    /// What was removed, as the source's bytes listed it.
    pub removed: AnnotationInfo,
    /// Its `/Popup`, removed with it; null when it had none on its page.
    pub popup: Option<AnnotationInfo>,
    /// Whether the saved listing no longer carries it: fewer annotations on
    /// its page match its kind, rect, quads, contents, author, flags and a
    /// `/NM` another writer set than before, by the number removed.
    pub removed_from_listing: bool,
    /// Whether its rect's pixels changed against the source render. Null
    /// for a link, which draws nothing, or when the crop could not be
    /// compared. False is not a failure: an annotation that drew nothing
    /// (hidden, or an empty appearance) changes nothing when removed.
    pub visible_change_in_render: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RemoveAnnotationsReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub removed: Vec<AnnotationRemoval>,
    pub annotations_before: usize,
    pub annotations_after: usize,
    pub note: &'static str,
}

/// One updated annotation, read back from the saved bytes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AnnotationUpdateOutcome {
    pub target: AnnotationRef,
    /// The annotation before the update, as the source's bytes listed it.
    pub before: AnnotationInfo,
    pub contents_read_back: Option<String>,
    pub author_read_back: Option<String>,
    /// Whether the saved bytes carry a drawable appearance. An update that
    /// loses one the source carried fails the verification.
    pub has_appearance: bool,
    /// Every field the update gave reads back as given (an empty string as
    /// absent).
    pub updated_as_requested: bool,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UpdateAnnotationsReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub updated: Vec<AnnotationUpdateOutcome>,
    pub note: &'static str,
}

impl AnnotationRef {
    pub(crate) fn is_position(&self) -> bool {
        matches!(self, Self::Position { .. })
    }
}

/// How a summary names an annotation: its `/NM`, or its page and index.
pub(crate) fn annotation_label(info: &AnnotationInfo) -> String {
    match &info.id {
        Some(id) => id.clone(),
        None => format!("page {} index {} ({})", info.page, info.index, info.subtype),
    }
}

/// The listing entry `target` names in `listing`. An id matching several
/// annotations is ambiguous and refused; so is one matching none.
fn resolve<'l>(
    target: &AnnotationRef,
    listing: &'l [AnnotationInfo],
    page_count: PdfPageIndex,
) -> Result<&'l AnnotationInfo, PdfError> {
    match target {
        AnnotationRef::Id { id } => {
            let mut found = listing
                .iter()
                .filter(|info| info.id.as_deref() == Some(id.as_str()));
            match (found.next(), found.next()) {
                (Some(info), None) => Ok(info),
                (None, _) => Err(PdfError::invalid(format!(
                    "no annotation has the id {id:?}; list them with annotations and use an id \
                     or a page and index from there"
                ))),
                (Some(first), Some(second)) => Err(PdfError::invalid(format!(
                    "the id {id:?} names more than one annotation (page {} index {} and page {} \
                     index {}); address it by page and index",
                    first.page, first.index, second.page, second.index
                ))),
            }
        }
        AnnotationRef::Position { page, index } => {
            page_index(*page, page_count)?;
            listing
                .iter()
                .find(|info| info.page == *page && info.index == *index)
                .ok_or_else(|| {
                    let on_page = listing.iter().filter(|info| info.page == *page).count();
                    PdfError::invalid(format!(
                        "page {page} has no annotation at index {index}; it has {on_page}"
                    ))
                })
        }
    }
}

/// Refuse a second target for the same annotation: which one wins would be
/// the order of the list, not the caller's intent.
fn refuse_repeats(resolved: &[&AnnotationInfo], what: &str) -> Result<(), PdfError> {
    for (at, info) in resolved.iter().enumerate() {
        if resolved[..at]
            .iter()
            .any(|other| other.page == info.page && other.index == info.index)
        {
            return Err(PdfError::invalid(format!(
                "{what} names the annotation at page {} index {} twice",
                info.page, info.index
            )));
        }
    }
    Ok(())
}

/// The form field a widget belongs to, by name, for a refusal that names it.
fn widget_field_name(document: &PdfiumDocument<'_>, info: &AnnotationInfo) -> String {
    pdfium::page_at(document, info.page as usize)
        .ok()
        .and_then(|page| {
            page.annotations()
                .get(info.index)
                .ok()
                .and_then(|annotation| annotation.as_form_field().and_then(|field| field.name()))
        })
        .unwrap_or_default()
}

/// The `/Annots` index `index` links to under `key` on page `page`.
fn linked_index(
    document: &PdfiumDocument<'_>,
    page: u32,
    index: usize,
    key: &str,
) -> Result<Option<usize>, PdfError> {
    pdfium::page_at(document, page as usize)?
        .annotations()
        .linked_annotation_index(index, key)
        .map_err(|error| {
            PdfError::backend(format!(
                "Could not read the {key} link of the annotation at page {page} index {index}: \
                 {error}"
            ))
        })
}

/// The `/Annots` index of the annotation whose pop-up `popup` is, on its
/// page: its `/Parent`, or, when that dictionary lacks the `/Type /Annot`
/// PDFium's link lookup requires, the annotation whose `/Popup` names it.
/// `None` for an orphan, and for a pair where neither side is typed.
fn popup_parent(
    document: &PdfiumDocument<'_>,
    listing: &[AnnotationInfo],
    popup: &AnnotationInfo,
) -> Result<Option<usize>, PdfError> {
    if let Some(parent) = linked_index(document, popup.page, popup.index, "Parent")? {
        return Ok(Some(parent));
    }
    for other in listing
        .iter()
        .filter(|other| other.page == popup.page && other.index != popup.index)
    {
        if linked_index(document, other.page, other.index, "Popup")? == Some(popup.index) {
            return Ok(Some(other.index));
        }
    }
    Ok(None)
}

/// Whether GlassPDF made `info`: its `/NM` carries GlassPDF's prefix. A
/// stamp GlassPDF made is a `free_text`, whose text it drew.
fn is_glasspdf(info: &AnnotationInfo) -> bool {
    info.id
        .as_deref()
        .is_some_and(|id| id.starts_with(ANNOTATION_ID_PREFIX))
}

/// An annotation as a listing compares it: [`AnnotationSignature`] without
/// its appearance, which a render fills in memory.
fn listing_key(info: &AnnotationInfo) -> AnnotationSignature {
    AnnotationSignature {
        has_appearance: false,
        ..AnnotationSignature::of(info)
    }
}

/// Whether `output` lists fewer annotations like `removed` on its page than
/// `before` did, by at least `count`: a removal proved by the listing
/// without an id, which a replay mints afresh.
fn gone_from_listing(
    removed: &AnnotationInfo,
    count: usize,
    before: &[AnnotationInfo],
    output: &[AnnotationInfo],
) -> bool {
    let key = listing_key(removed);
    let like = |listing: &[AnnotationInfo]| {
        listing
            .iter()
            .filter(|info| info.page == removed.page && listing_key(info) == key)
            .count()
    };
    like(output) + count <= like(before)
}

/// An update reads back as asked: an empty string reads as absent.
fn reads_back(asked: &Option<String>, read: &Option<String>) -> bool {
    match asked {
        None => true,
        Some(text) => read.as_deref() == Some(text.as_str()).filter(|text| !text.is_empty()),
    }
}

impl PdfDocument {
    /// Remove annotations, each with its `/Popup`, returning the new document
    /// and what the saved bytes show. `self` is untouched. A position target
    /// addresses this revision's `/Annots`. Refuses a form widget (removing
    /// one breaks its AcroForm field), a pop-up whose parent is on its page
    /// (remove the parent; a pair with neither dictionary typed `/Annot` is
    /// not linked, see [`popup_parent`]), and a target that resolves to no
    /// annotation or to one another target also names.
    pub fn remove_annotations(
        &self,
        targets: &[AnnotationRef],
    ) -> Result<(PdfDocument, RemoveAnnotationsReport), PdfError> {
        if targets.is_empty() {
            return Err(PdfError::invalid(
                "remove_annotations needs at least one target",
            ));
        }
        let _pdfium_guard = backend::operation_guard();
        self.ensure_permitted("remove annotations", PdfWritePermission::Annotate)?;
        let hooks = self.hooks();
        let scratch = self.scratch()?;
        // The bytes' own listing, read before anything renders the scratch.
        let before = collect_annotations(&scratch, hooks.as_ref())?;
        let page_count = scratch.pages().len();
        let resolved = targets
            .iter()
            .map(|target| resolve(target, &before, page_count))
            .collect::<Result<Vec<_>, _>>()?;
        refuse_repeats(&resolved, "remove_annotations")?;
        let mut popups = Vec::with_capacity(resolved.len());
        for info in &resolved {
            match info.kind {
                AnnotationKind::Widget => {
                    return Err(PdfError::unsupported(format!(
                        "the annotation at page {} index {} is the widget of form field {:?}; \
                         removing a form widget breaks the AcroForm. Nothing was written. Fill \
                         or clear the field with fill_form instead.",
                        info.page,
                        info.index,
                        widget_field_name(&scratch, info)
                    )))
                }
                AnnotationKind::Popup => {
                    if let Some(parent) = popup_parent(&scratch, &before, info)? {
                        return Err(PdfError::unsupported(format!(
                            "the annotation at page {} index {} is the pop-up of the annotation \
                             at index {parent}; remove that one and its pop-up goes with it. \
                             Nothing was written.",
                            info.page, info.index
                        )));
                    }
                }
                _ => {}
            }
            let popup = linked_index(&scratch, info.page, info.index, "Popup")?
                .and_then(|index| {
                    before
                        .iter()
                        .find(|other| other.page == info.page && other.index == index)
                })
                .cloned();
            popups.push(popup);
        }

        // Delete per page in descending index order, so no deletion shifts
        // an index still to be deleted.
        let mut doomed: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (info, popup) in resolved.iter().zip(&popups) {
            doomed.entry(info.page).or_default().push(info.index);
            if let Some(popup) = popup {
                doomed.entry(popup.page).or_default().push(popup.index);
            }
        }
        let mut removed_total = 0;
        for (page_number, indices) in &mut doomed {
            indices.sort_unstable_by(|a, b| b.cmp(a));
            indices.dedup();
            removed_total += indices.len();
            let mut page = scratch
                .pages()
                .get((*page_number - 1) as PdfPageIndex)
                .map_err(|error| {
                    PdfError::backend(format!("Could not open page {page_number}: {error}"))
                })?;
            // An /Annots-only edit must never rewrite the content stream.
            page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
            let annotations = page.annotations_mut();
            for index in indices.iter() {
                let annotation = annotations.get(*index).map_err(|error| {
                    PdfError::backend(format!(
                        "Could not open the annotation at page {page_number} index {index}: \
                         {error}"
                    ))
                })?;
                annotations.delete_annotation(annotation).map_err(|error| {
                    PdfError::backend(format!(
                        "Could not remove the annotation at page {page_number} index {index}: \
                         {error}"
                    ))
                })?;
            }
        }

        let output = save_as_document(&scratch, hooks, self.password())?;
        drop(scratch);
        let after = collect_annotations(output.inner(), hooks.as_ref())?;
        if after.len() + removed_total != before.len() {
            return Err(PdfError::backend(format!(
                "the saved file has {} annotations; the source had {} and {removed_total} were \
                 removed",
                after.len(),
                before.len()
            )));
        }
        // Baselines from a fresh parse of the source, so the render's
        // in-memory appearances land on neither `self` nor the output.
        let baseline = self.scratch()?;
        let drawn = |info: &AnnotationInfo| {
            (info.kind != AnnotationKind::Link).then(|| (info.page as PdfPageIndex - 1, info.rect))
        };
        let crops = resolved.iter().map(|info| drawn(info)).collect::<Vec<_>>();
        let was = crop_rects(&baseline, &crops, hooks.as_ref())?;
        drop(baseline);
        let now = crop_rects(output.inner(), &crops, hooks.as_ref())?;
        let removed = targets
            .iter()
            .zip(&resolved)
            .zip(popups)
            .zip(was.iter().zip(&now))
            .map(|(((target, info), popup), (was, now))| {
                let count = resolved
                    .iter()
                    .filter(|other| {
                        other.page == info.page && listing_key(other) == listing_key(info)
                    })
                    .count();
                AnnotationRemoval {
                    target: target.clone(),
                    removed: (*info).clone(),
                    popup,
                    removed_from_listing: gone_from_listing(info, count, &before, &after),
                    visible_change_in_render: (!was.is_empty() && was.len() == now.len())
                        .then(|| color_changed(was, now)),
                }
            })
            .collect();
        let report = RemoveAnnotationsReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            removed,
            annotations_before: before.len(),
            annotations_after: after.len(),
            note: "Each annotation's /Annots entry was removed, with its /Popup; no page content \
                   stream was regenerated, so whatever the annotation covered is unchanged. \
                   removed_from_listing is read from the saved bytes. Removal is not redaction: \
                   GlassPDF checks the listing, not the bytes, for the removed text. A /Popup is \
                   found only when typed /Annot (PDFium's rule); an untyped one stays listed, \
                   as does a reply to a removed annotation (/IRT). A pop-up is refused as a \
                   target when either it or its parent is typed /Annot; an untyped pair is not \
                   linked, so its pop-up is removed alone.",
        };
        Ok((output, report))
    }

    /// Change existing annotations' contents or author, returning the new
    /// document and what the saved bytes read back. `self` is untouched. A
    /// position target addresses this revision's `/Annots`. Refuses a form
    /// widget (its `/T` is the field's name), a pop-up (update its parent),
    /// a contents change on a `/FreeText` or a GlassPDF `free_text` (its text
    /// is drawn into its appearance) or on another writer's stamp (whether
    /// it draws its `/Contents` is unknown), an update that changes nothing,
    /// and a target that resolves to no annotation or to one another update
    /// also names.
    pub fn update_annotations(
        &self,
        updates: &[AnnotationUpdate],
    ) -> Result<(PdfDocument, UpdateAnnotationsReport), PdfError> {
        if updates.is_empty() {
            return Err(PdfError::invalid(
                "update_annotations needs at least one update",
            ));
        }
        if let Some(update) = updates
            .iter()
            .find(|update| update.contents.is_none() && update.author.is_none())
        {
            return Err(PdfError::invalid(format!(
                "the update of {:?} changes nothing: give contents, author or both",
                update.target
            )));
        }
        let _pdfium_guard = backend::operation_guard();
        self.ensure_permitted("update annotations", PdfWritePermission::Annotate)?;
        let hooks = self.hooks();
        let scratch = self.scratch()?;
        let before = collect_annotations(&scratch, hooks.as_ref())?;
        let page_count = scratch.pages().len();
        let resolved = updates
            .iter()
            .map(|update| resolve(&update.target, &before, page_count))
            .collect::<Result<Vec<_>, _>>()?;
        refuse_repeats(&resolved, "update_annotations")?;
        for (update, info) in updates.iter().zip(&resolved) {
            let at = format!("the annotation at page {} index {}", info.page, info.index);
            match info.kind {
                AnnotationKind::Widget => {
                    return Err(PdfError::unsupported(format!(
                        "{at} is the widget of form field {:?}, whose /T is the field's name; \
                         an update would rename the field. Nothing was written. Change its \
                         value with fill_form.",
                        widget_field_name(&scratch, info)
                    )))
                }
                AnnotationKind::Popup => {
                    return Err(PdfError::unsupported(format!(
                        "{at} is a pop-up, which shows its parent's contents; update the parent. \
                         Nothing was written."
                    )))
                }
                AnnotationKind::FreeText if update.contents.is_some() => {
                    return Err(PdfError::unsupported(format!(
                        "{at} is a FreeText, whose text is drawn into its appearance, so new \
                         contents would not change what it shows. Nothing was written. Remove \
                         it with remove_annotations and create a new free_text."
                    )))
                }
                AnnotationKind::Stamp if update.contents.is_some() && is_glasspdf(info) => {
                    return Err(PdfError::unsupported(format!(
                        "{at} is a GlassPDF free_text (a Stamp), whose text is drawn into its \
                         appearance, so new contents would not change what it shows. Nothing \
                         was written. Remove it with remove_annotations and create a new \
                         free_text."
                    )))
                }
                AnnotationKind::Stamp if update.contents.is_some() => {
                    return Err(PdfError::unsupported(format!(
                        "{at} is a Stamp another writer made. GlassPDF cannot tell whether a \
                         stamp draws its /Contents, so it does not change them: the result could \
                         show the old text. Nothing was written. Its author can be updated."
                    )))
                }
                _ => {}
            }
        }

        let now = chrono::DateTime::<chrono::Utc>::from(hooks.now());
        for (update, info) in updates.iter().zip(&resolved) {
            let mut page = scratch
                .pages()
                .get((info.page - 1) as PdfPageIndex)
                .map_err(|error| {
                    PdfError::backend(format!("Could not open page {}: {error}", info.page))
                })?;
            page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
            let what = format!("the annotation at page {} index {}", info.page, info.index);
            let mut annotation = page
                .annotations_mut()
                .get(info.index)
                .map_err(|error| PdfError::backend(format!("Could not open {what}: {error}")))?;
            if let Some(contents) = &update.contents {
                annotation.set_contents(contents).map_err(|error| {
                    PdfError::backend(format!("Could not set the contents of {what}: {error}"))
                })?;
            }
            if let Some(author) = &update.author {
                annotation.set_creator(author).map_err(|error| {
                    PdfError::backend(format!("Could not set the author of {what}: {error}"))
                })?;
            }
            // Last: every other setter stamps /M with the system clock.
            annotation
                .set_modification_date(now)
                .map_err(|error| PdfError::backend(format!("Could not date {what}: {error}")))?;
        }

        let output = save_as_document(&scratch, hooks, self.password())?;
        drop(scratch);
        let after = collect_annotations(output.inner(), hooks.as_ref())?;
        if after.len() != before.len() {
            return Err(PdfError::backend(format!(
                "the saved file has {} annotations; the source had {} and an update adds or \
                 removes none",
                after.len(),
                before.len()
            )));
        }
        let mut updated = Vec::with_capacity(updates.len());
        for (update, info) in updates.iter().zip(&resolved) {
            // An update moves nothing in /Annots, so the saved annotation is
            // at the same page and index, with the same subtype and rect.
            let saved = after
                .iter()
                .find(|other| other.page == info.page && other.index == info.index)
                .filter(|other| {
                    other.subtype == info.subtype
                        && other.rect.map(half_points) == info.rect.map(half_points)
                })
                .ok_or_else(|| {
                    PdfError::backend(format!(
                        "the updated annotation at page {} index {} is not where it was in the \
                         saved file",
                        info.page, info.index
                    ))
                })?;
            updated.push(AnnotationUpdateOutcome {
                target: update.target.clone(),
                before: (*info).clone(),
                contents_read_back: saved.contents.clone(),
                author_read_back: saved.author.clone(),
                has_appearance: saved.has_appearance,
                updated_as_requested: reads_back(&update.contents, &saved.contents)
                    && reads_back(&update.author, &saved.author),
            });
        }
        let report = UpdateAnnotationsReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            updated,
            note: "Only /Contents, /T (the author) and /M changed, in place; no page content \
                   stream or appearance stream was regenerated. Each value is read back from the \
                   saved bytes. Colour cannot be changed: PDFium refuses to recolour an \
                   annotation with an appearance stream, so remove it and annotate again.",
        };
        Ok((output, report))
    }

    /// `remove_annotations`' listing check on `output`, a document that
    /// claims to be this one after `report`'s removals and possibly more:
    /// each removal's `removed_from_listing` recomputed there, the rest of
    /// the report kept.
    pub(crate) fn recheck_removal(
        &self,
        report: &RemoveAnnotationsReport,
        output: &PdfDocument,
    ) -> Result<RemoveAnnotationsReport, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let hooks = self.hooks().as_ref();
        let before = collect_annotations(self.inner(), hooks)?;
        let after = collect_annotations(output.inner(), hooks)?;
        let removed = report
            .removed
            .iter()
            .map(|removal| {
                let key = listing_key(&removal.removed);
                let count = report
                    .removed
                    .iter()
                    .filter(|other| {
                        other.removed.page == removal.removed.page
                            && listing_key(&other.removed) == key
                    })
                    .count();
                AnnotationRemoval {
                    removed_from_listing: gone_from_listing(
                        &removal.removed,
                        count,
                        &before,
                        &after,
                    ),
                    ..removal.clone()
                }
            })
            .collect();
        Ok(RemoveAnnotationsReport {
            output_revision: output.revision()?.clone(),
            removed,
            annotations_after: after.len(),
            ..report.clone()
        })
    }
}

/// `update_annotations`' read-back on `output`, a document that claims to be
/// the update's source with `report`'s updates and possibly more. Each
/// outcome is matched in `unmatched` (the output's listing, read before
/// anything rendered it, less what earlier steps matched) by page, subtype,
/// rect, quads and the contents and author it read back, and taken out of
/// it; its appearance is re-read there. An outcome with no match is not
/// `updated_as_requested`.
pub(crate) fn recheck_update(
    report: &UpdateAnnotationsReport,
    output: &PdfDocument,
    unmatched: &mut Vec<AnnotationInfo>,
) -> Result<UpdateAnnotationsReport, PdfError> {
    let key = |info: &AnnotationInfo, contents: &Option<String>, author: &Option<String>| {
        (
            info.page,
            info.subtype.clone(),
            info.rect.map(half_points),
            info.quads
                .iter()
                .map(|quad| quad.map(half_points))
                .collect::<Vec<_>>(),
            contents.clone(),
            author.clone(),
        )
    };
    let updated = report
        .updated
        .iter()
        .map(|outcome| {
            let wanted = key(
                &outcome.before,
                &outcome.contents_read_back,
                &outcome.author_read_back,
            );
            let found = unmatched
                .iter()
                .position(|info| key(info, &info.contents, &info.author) == wanted)
                .map(|at| unmatched.remove(at));
            match found {
                Some(info) => AnnotationUpdateOutcome {
                    has_appearance: info.has_appearance,
                    ..outcome.clone()
                },
                None => AnnotationUpdateOutcome {
                    updated_as_requested: false,
                    ..outcome.clone()
                },
            }
        })
        .collect();
    Ok(UpdateAnnotationsReport {
        output_revision: output.revision()?.clone(),
        updated,
        ..report.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::super::annotations::tests::annotated_fixture;
    use super::*;
    use crate::testing::{
        assemble_pdf, pdfium_or_skip, refusal_or_skip, representative_document, stream,
        REPRESENTATIVE_NOTE_ID,
    };
    use crate::{FreeTextOp, PdfOperation, PdfTransaction, PdfVerificationStatus, StickyNoteOp};

    fn open(bytes: Vec<u8>) -> Option<PdfDocument> {
        pdfium_or_skip(PdfDocument::open(bytes), "open")
    }

    fn by_id(id: &str) -> AnnotationRef {
        AnnotationRef::Id { id: id.to_string() }
    }

    fn at(page: u32, index: usize) -> AnnotationRef {
        AnnotationRef::Position { page, index }
    }

    /// The document's listing from its own bytes, as a fresh open reads it.
    fn listing(document: &PdfDocument) -> Vec<AnnotationInfo> {
        PdfDocument::open(document.bytes().unwrap().into_owned())
            .unwrap()
            .annotations()
            .unwrap()
    }

    /// RGB crop of `rect` on `page`, from a fresh parse of `document`.
    fn crop(document: &PdfDocument, page: u32, rect: [f32; 4]) -> Vec<[u8; 3]> {
        let fresh = PdfDocument::open(document.bytes().unwrap().into_owned()).unwrap();
        let _guard = backend::operation_guard();
        rect_rgb_pixels(fresh.inner(), page as PdfPageIndex - 1, rect).unwrap()
    }

    fn sticky(page: u32, at: [f32; 2], contents: &str) -> AnnotationOp {
        AnnotationOp::StickyNote(StickyNoteOp {
            page,
            at,
            contents: contents.to_string(),
            author: "Tester".to_string(),
            color: [255, 220, 60],
        })
    }

    /// Acceptance: annotate, then remove by the id the receipt named. The
    /// note is gone from the saved listing with nothing else, and its rect's
    /// pixels are the source's again.
    #[test]
    fn annotate_then_remove_by_id_restores_the_listing_and_the_pixels() {
        let Some(source) = open(representative_document()) else {
            return;
        };
        let (annotated, report) = source
            .annotate(&[
                sticky(1, [450.0, 600.0], "Remove me"),
                sticky(1, [300.0, 600.0], "Keep me"),
            ])
            .unwrap();
        let note = &report.annotations[0];
        let (removed, removal) = annotated.remove_annotations(&[by_id(&note.id)]).unwrap();
        let entry = &removal.removed[0];
        assert_eq!(entry.removed.id.as_deref(), Some(note.id.as_str()));
        assert_eq!(entry.removed.contents.as_deref(), Some("Remove me"));
        assert!(entry.removed_from_listing, "{removal:#?}");
        assert_eq!(entry.visible_change_in_render, Some(true), "{removal:#?}");
        assert!(entry.popup.is_none());
        assert_eq!(removal.annotations_after + 1, removal.annotations_before);
        let after = listing(&removed);
        assert!(after
            .iter()
            .all(|info| info.id.as_deref() != Some(note.id.as_str())));
        assert!(after
            .iter()
            .any(|info| info.contents.as_deref() == Some("Keep me")));
        assert_eq!(after.len(), listing(&source).len() + 1);
        let (was, now) = (crop(&source, 1, note.rect), crop(&removed, 1, note.rect));
        assert!(!was.is_empty());
        assert!(
            !color_changed(&was, &now),
            "{} pixels still differ from the source",
            super::super::raster::changed_pixels(&was, &now)
        );
        assert!(color_changed(&was, &crop(&annotated, 1, note.rect)));
    }

    /// Acceptance: another writer's note (`fixture-note`, from the corpus)
    /// removed by its id; the links beside it stay.
    #[test]
    fn another_writers_note_is_removed_by_its_id() {
        let Some(source) = crate::corpus::open_fixture("linked-annotated.pdf") else {
            return;
        };
        let (output, report) = source.remove_annotations(&[by_id("fixture-note")]).unwrap();
        let removal = &report.removed[0];
        assert!(removal.removed_from_listing, "{report:#?}");
        assert_eq!(removal.removed.author.as_deref(), Some("GlassWork fixture"));
        assert_eq!(removal.visible_change_in_render, Some(true), "{report:#?}");
        let after = listing(&output);
        assert!(after
            .iter()
            .all(|info| info.id.as_deref() != Some("fixture-note")));
        assert_eq!(
            after
                .iter()
                .filter(|info| info.kind == AnnotationKind::Link)
                .count(),
            2
        );
        assert_eq!(
            output.page_content(1).unwrap().links,
            source.page_content(1).unwrap().links
        );
    }

    /// Several positions on one page, in one edit: each resolves against
    /// the source before any is removed, and the deletes run from the
    /// highest index down, so the one between them survives.
    #[test]
    fn positions_on_one_page_resolve_before_any_removal_shifts_them() {
        let Some(source) = open(representative_document()) else {
            return;
        };
        let (annotated, report) = source
            .annotate(&[
                sticky(1, [300.0, 500.0], "First"),
                sticky(1, [350.0, 500.0], "Second"),
                sticky(1, [400.0, 500.0], "Third"),
            ])
            .unwrap();
        let [first, _, third] = [0, 1, 2].map(|at| report.annotations[at].index);
        let (output, removal) = annotated
            .remove_annotations(&[at(1, third), at(1, first)])
            .unwrap();
        let removed: Vec<_> = removal
            .removed
            .iter()
            .map(|entry| entry.removed.contents.clone().unwrap())
            .collect();
        assert_eq!(removed, ["Third", "First"]);
        let contents: Vec<_> = listing(&output)
            .into_iter()
            .filter_map(|info| info.contents)
            .collect();
        assert!(contents.contains(&"Second".to_string()), "{contents:?}");
        assert!(
            !contents.contains(&"First".to_string()) && !contents.contains(&"Third".to_string())
        );
    }

    /// Acceptance: a form widget is refused naming its field, for removal
    /// and for update (its `/T` is the field's name); nothing is written.
    #[test]
    fn a_form_widget_is_refused_naming_its_field() {
        let Some(source) = open(representative_document()) else {
            return;
        };
        let widget = source
            .annotations()
            .unwrap()
            .into_iter()
            .find(|info| info.kind == AnnotationKind::Widget)
            .unwrap();
        let target = at(widget.page, widget.index);
        let error = source
            .remove_annotations(std::slice::from_ref(&target))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("form field \"name\""), "{error}");
        assert!(error.message.contains("breaks the AcroForm"), "{error}");
        let error = source
            .update_annotations(&[AnnotationUpdate {
                target,
                contents: None,
                author: Some("Renamed".to_string()),
            }])
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("form field \"name\""), "{error}");
        assert_eq!(
            source.bytes().unwrap(),
            representative_document().as_slice()
        );
    }

    /// Acceptance: contents and author read back from a fresh open of the
    /// saved bytes, and `/M` carries the host clock, not the system's.
    #[test]
    fn an_update_reads_back_after_reopen_and_dates_with_the_host_clock() {
        let Some(source) = open(representative_document()) else {
            return;
        };
        let update = AnnotationUpdate {
            target: by_id(REPRESENTATIVE_NOTE_ID),
            contents: Some("Updated contents".to_string()),
            author: Some("Updated author".to_string()),
        };
        let (output, report) = source.update_annotations(&[update]).unwrap();
        let outcome = &report.updated[0];
        assert!(outcome.updated_as_requested, "{report:#?}");
        assert_eq!(outcome.before.contents.as_deref(), Some("Existing note"));
        assert_eq!(
            outcome.contents_read_back.as_deref(),
            Some("Updated contents")
        );
        assert_eq!(outcome.author_read_back.as_deref(), Some("Updated author"));
        let reopened = listing(&output);
        let note = reopened
            .iter()
            .find(|info| info.id.as_deref() == Some(REPRESENTATIVE_NOTE_ID))
            .unwrap();
        assert_eq!(note.contents.as_deref(), Some("Updated contents"));
        assert_eq!(note.author.as_deref(), Some("Updated author"));
        assert_eq!(note.rect, outcome.before.rect);
        assert_eq!(reopened.len(), listing(&source).len());
        // An author-only update keeps the contents.
        let (kept, _) = output
            .update_annotations(&[AnnotationUpdate {
                target: by_id(REPRESENTATIVE_NOTE_ID),
                contents: None,
                author: Some("Second author".to_string()),
            }])
            .unwrap();
        let note = listing(&kept)
            .into_iter()
            .find(|info| info.id.as_deref() == Some(REPRESENTATIVE_NOTE_ID))
            .unwrap();
        assert_eq!(note.contents.as_deref(), Some("Updated contents"));
        assert_eq!(note.author.as_deref(), Some("Second author"));
        // An empty string clears the contents, and reads back as cleared.
        let (cleared, report) = kept
            .update_annotations(&[AnnotationUpdate {
                target: by_id(REPRESENTATIVE_NOTE_ID),
                contents: Some(String::new()),
                author: None,
            }])
            .unwrap();
        assert!(report.updated[0].updated_as_requested, "{report:#?}");
        assert_eq!(report.updated[0].contents_read_back, None);
        assert!(listing(&cleared)
            .iter()
            .any(|info| info.id.as_deref() == Some(REPRESENTATIVE_NOTE_ID)
                && info.contents.is_none()));
        struct Clock;
        impl crate::PdfHooks for Clock {
            fn now(&self) -> std::time::SystemTime {
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
            }
        }
        let fixed = PdfDocument::open(representative_document())
            .unwrap()
            .with_hooks(std::sync::Arc::new(Clock));
        let (dated, _) = fixed
            .update_annotations(&[AnnotationUpdate {
                target: by_id(REPRESENTATIVE_NOTE_ID),
                contents: Some("Dated".to_string()),
                author: None,
            }])
            .unwrap();
        let note = listing(&dated)
            .into_iter()
            .find(|info| info.id.as_deref() == Some(REPRESENTATIVE_NOTE_ID))
            .unwrap();
        assert_eq!(
            note.modified.as_deref(),
            Some("D:20231114221320Z00'00'"),
            "{note:?}"
        );
    }

    /// Acceptance: a contents update of a `free_text` stamp (GlassPDF's) or
    /// a `/FreeText` (another writer's) is refused with the way to do it; an
    /// author update of either is not. Colour is not in the update at all,
    /// so it is refused by name like any unknown field.
    #[test]
    fn drawn_text_contents_and_colour_updates_are_refused_with_guidance() {
        let dir = tempfile::tempdir().unwrap();
        let Some(source) = open(std::fs::read(annotated_fixture(dir.path())).unwrap()) else {
            return;
        };
        let (stamped, report) = source
            .annotate(&[AnnotationOp::FreeText(FreeTextOp {
                page: 1,
                rect: [300.0, 300.0, 500.0, 340.0],
                contents: "Drawn text".to_string(),
                size: 12.0,
                author: "Tester".to_string(),
                color: [0, 0, 0],
            })])
            .unwrap();
        let stamp = by_id(&report.annotations[0].id);
        let free_text = stamped
            .annotations()
            .unwrap()
            .into_iter()
            .find(|info| info.subtype == "FreeText")
            .unwrap();
        for target in [stamp, at(free_text.page, free_text.index)] {
            let error = stamped
                .update_annotations(&[AnnotationUpdate {
                    target: target.clone(),
                    contents: Some("New words".to_string()),
                    author: None,
                }])
                .unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
            assert!(
                error.message.contains("drawn into its appearance"),
                "{error}"
            );
            assert!(error.message.contains("remove_annotations"), "{error}");
            assert!(error.message.contains("new free_text"), "{error}");
            let (_, renamed) = stamped
                .update_annotations(&[AnnotationUpdate {
                    target,
                    contents: None,
                    author: Some("New author".to_string()),
                }])
                .unwrap();
            assert!(renamed.updated[0].updated_as_requested, "{renamed:#?}");
        }
        // Another writer's rubber stamp: its /Contents may be a comment or
        // drawn text, which GlassPDF cannot tell apart, so a contents change
        // is refused without advising a free_text that would lose its art.
        let foreign = open(assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Annots [5 0 R] >>"
                .to_string(),
            stream("0 0 1 rg 72 72 20 20 re f"),
            "<< /Type /Annot /Subtype /Stamp /Name /Approved /Rect [100 600 250 650] /F 4 \
             /NM (approved-stamp) /Contents (Approved by finance) /T (Finance) >>"
                .to_string(),
        ]))
        .unwrap();
        let error = foreign
            .update_annotations(&[AnnotationUpdate {
                target: by_id("approved-stamp"),
                contents: Some("New words".to_string()),
                author: None,
            }])
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("cannot tell whether"), "{error}");
        assert!(!error.message.contains("free_text"), "{error}");
        let (_, renamed) = foreign
            .update_annotations(&[AnnotationUpdate {
                target: by_id("approved-stamp"),
                contents: None,
                author: Some("New author".to_string()),
            }])
            .unwrap();
        assert!(renamed.updated[0].updated_as_requested, "{renamed:#?}");
        let colour = serde_json::from_value::<AnnotationUpdate>(serde_json::json!({
            "target": {"id": "x"}, "color": [255, 0, 0]
        }))
        .unwrap_err()
        .to_string();
        assert!(colour.contains("color"), "{colour}");
    }

    /// A page with a sticky note and its pop-up, as Preview and Acrobat
    /// write them: the note's `/Popup` and the pop-up's `/Parent` link the
    /// pair, and both are in `/Annots`.
    fn note_with_popup() -> Vec<u8> {
        note_with_popup_typed(TYPED, TYPED)
    }

    const TYPED: &str = "/Type /Annot ";

    /// [`note_with_popup`] with `note_type` and `popup_type` in front of the
    /// note's and the pop-up's `/Subtype`: `""` leaves out the optional
    /// `/Type`.
    fn note_with_popup_typed(note_type: &str, popup_type: &str) -> Vec<u8> {
        assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Annots [5 0 R 6 0 R 7 0 R] >>"
                .to_string(),
            stream("0 0 1 rg 72 72 20 20 re f"),
            format!(
                "<< {note_type}/Subtype /Text /Rect [100 700 120 720] /F 4 /NM (with-popup) \
                 /Contents (Secret review comment) /T (Reviewer) /Popup 6 0 R >>"
            ),
            format!(
                "<< {popup_type}/Subtype /Popup /Rect [130 600 330 700] /Parent 5 0 R \
                 /Open false >>"
            ),
            "<< /Type /Annot /Subtype /Square /Rect [300 300 400 400] /C [1 0 0] /F 4 \
             /NM (bystander) >>"
                .to_string(),
        ])
    }

    /// The design's trap: deleting a parent alone would leave its pop-up in
    /// `/Annots` pointing at a dictionary no page lists. The pop-up goes
    /// with it, and targeting the pop-up itself is refused, naming the
    /// parent.
    #[test]
    fn a_note_is_removed_with_its_popup_and_a_parented_popup_is_refused() {
        let Some(source) = open(note_with_popup()) else {
            return;
        };
        let before = source.annotations().unwrap();
        assert_eq!(before[1].kind, AnnotationKind::Popup);
        // Refused whichever side carries `/Type /Annot`: the pop-up's
        // `/Parent` link, or the untyped parent's `/Popup` link to it.
        for parent_type in [TYPED, ""] {
            let pair = open(note_with_popup_typed(parent_type, TYPED)).unwrap();
            let error = pair.remove_annotations(&[at(1, 1)]).unwrap_err();
            assert_eq!(
                error.kind,
                PdfErrorKind::Unsupported,
                "{parent_type:?}: {error}"
            );
            assert!(
                error
                    .message
                    .contains("pop-up of the annotation at index 0"),
                "{parent_type:?}: {error}"
            );
        }
        let (output, report) = source.remove_annotations(&[by_id("with-popup")]).unwrap();
        let removal = &report.removed[0];
        assert!(removal.removed_from_listing, "{report:#?}");
        assert_eq!(
            removal.popup.as_ref().map(|popup| popup.kind),
            Some(AnnotationKind::Popup)
        );
        assert_eq!(
            (report.annotations_before, report.annotations_after),
            (3, 1)
        );
        let after = listing(&output);
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!(after[0].id.as_deref(), Some("bystander"));

        // The limit the note states: PDFium follows `/Popup` only to a
        // dictionary typed `/Annot`, so an untyped pop-up stays listed.
        let untyped = open(note_with_popup_typed(TYPED, "")).unwrap();
        let (output, report) = untyped.remove_annotations(&[by_id("with-popup")]).unwrap();
        assert!(report.removed[0].removed_from_listing, "{report:#?}");
        assert!(report.removed[0].popup.is_none(), "{report:#?}");
        let kinds: Vec<_> = listing(&output).into_iter().map(|info| info.kind).collect();
        assert_eq!(kinds, [AnnotationKind::Popup, AnnotationKind::Square]);
        // And an untyped pair is not linked either way, so its pop-up is
        // removed alone, as the note says.
        let neither = open(note_with_popup_typed("", "")).unwrap();
        let (_, report) = neither.remove_annotations(&[at(1, 1)]).unwrap();
        assert!(report.removed[0].removed_from_listing, "{report:#?}");
        assert!(report.note.contains("an untyped pair is not linked"));
    }

    /// Measured 2026-09-29, recorded in the module comment: the local
    /// PDFium's full rewrite leaves a removed annotation's dictionary out
    /// of the saved bytes — a note nothing else references, and a note with
    /// its pop-up, which reference each other. The report still claims no
    /// redaction; this pins what was observed, so a PDFium that keeps them
    /// fails here and the comment gets corrected.
    #[test]
    fn a_removed_annotation_leaves_the_saved_bytes() {
        let contains = |bytes: &[u8], needle: &[u8]| {
            bytes.windows(needle.len()).any(|window| window == needle)
        };
        for (bytes, id, secret) in [
            (
                note_with_popup(),
                "with-popup",
                &b"Secret review comment"[..],
            ),
            (
                representative_document(),
                REPRESENTATIVE_NOTE_ID,
                &b"Existing note"[..],
            ),
        ] {
            let Some(source) = open(bytes.clone()) else {
                return;
            };
            assert!(contains(&bytes, secret));
            let (output, report) = source.remove_annotations(&[by_id(id)]).unwrap();
            let saved = output.bytes().unwrap();
            let kept = (contains(&saved, secret), contains(&saved, id.as_bytes()));
            eprintln!("{id}: removed /Contents and /NM still in the saved bytes: {kept:?}");
            assert_eq!(kept, (false, false), "{id}");
            assert!(report.note.contains("Removal is not redaction"));
        }
    }

    /// Resolution refuses what it cannot pin to one annotation, before
    /// anything is written.
    #[test]
    fn unresolvable_repeated_and_empty_targets_are_refused() {
        let Some(source) = open(representative_document()) else {
            return;
        };
        let refused = |result: Result<(PdfDocument, RemoveAnnotationsReport), PdfError>| {
            let error = refusal_or_skip(result, "remove").unwrap();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            error.message
        };
        assert!(refused(source.remove_annotations(&[by_id("nope")]))
            .contains("no annotation has the id \"nope\""));
        assert!(refused(source.remove_annotations(&[at(2, 9)]))
            .contains("page 2 has no annotation at index 9"));
        assert!(refused(source.remove_annotations(&[at(3, 0)])).contains("out of range"));
        assert!(refused(source.remove_annotations(&[])).contains("at least one"));
        let note = source
            .annotations()
            .unwrap()
            .into_iter()
            .find(|info| info.id.as_deref() == Some(REPRESENTATIVE_NOTE_ID))
            .unwrap();
        assert!(refused(
            source.remove_annotations(&[by_id(REPRESENTATIVE_NOTE_ID), at(note.page, note.index)])
        )
        .contains("twice"));
        let (twice, _) = source
            .annotate(&[AnnotationOp::Link(crate::LinkOp {
                page: 1,
                rect: [300.0, 300.0, 400.0, 320.0],
                url: Some("https://example.com/a".to_string()),
                page_target: None,
            })])
            .unwrap();
        // Two annotations sharing one /NM: the id is ambiguous.
        let duplicated = {
            let _guard = backend::operation_guard();
            let document = backend::open_bytes(twice.bytes().unwrap().into_owned(), None).unwrap();
            {
                use pdfium_render::prelude::PdfPageAnnotationCommon as _;
                let page = document.pages().get(0).unwrap();
                let mut last = page.annotations().last().unwrap();
                last.set_name(REPRESENTATIVE_NOTE_ID).unwrap();
            }
            document.save_to_bytes().unwrap()
        };
        let duplicated = PdfDocument::open(duplicated).unwrap();
        assert!(
            refused(duplicated.remove_annotations(&[by_id(REPRESENTATIVE_NOTE_ID)]))
                .contains("names more than one annotation")
        );
        let error = source
            .update_annotations(&[AnnotationUpdate {
                target: by_id(REPRESENTATIVE_NOTE_ID),
                contents: None,
                author: None,
            }])
            .unwrap_err();
        assert!(error.message.contains("changes nothing"), "{error}");
    }

    /// Acceptance: a `{page, index}` target needs `base_revision`, and is
    /// refused after an edit that removes annotations; an id is not.
    #[test]
    fn a_position_target_needs_the_revision_guard_and_no_earlier_removal() {
        let Some(source) = open(representative_document()) else {
            return;
        };
        let note = source
            .annotations()
            .unwrap()
            .into_iter()
            .find(|info| info.id.as_deref() == Some(REPRESENTATIVE_NOTE_ID))
            .unwrap();
        let remove = |target: AnnotationRef| PdfOperation::RemoveAnnotations {
            targets: vec![target],
        };
        let transaction = |guarded: bool, edits: Vec<PdfOperation>| PdfTransaction {
            base_revision: guarded.then(|| source.revision().unwrap().clone()),
            actor: None,
            edits,
        };
        let error = source
            .apply(&transaction(false, vec![remove(at(note.page, note.index))]))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("Give base_revision"), "{error}");
        let update = PdfOperation::UpdateAnnotations {
            updates: vec![AnnotationUpdate {
                target: at(note.page, note.index),
                contents: Some("x".to_string()),
                author: None,
            }],
        };
        let error = source
            .apply(&transaction(
                true,
                vec![remove(by_id(REPRESENTATIVE_NOTE_ID)), update.clone()],
            ))
            .unwrap_err();
        assert!(
            error
                .message
                .contains("edit 2 addresses an annotation by page and index after edit 1"),
            "{error}"
        );
        // Every page move shifts positions too: after a reorder, page 2's
        // note is on page 1; after deleting page 1 there is no page 2; after
        // a blank page before page 1, page 2 is the old page 1. A flatten
        // empties the pages it bakes, so no position there survives it.
        for mover in [
            PdfOperation::Flatten {
                pages: Some(vec![2]),
            },
            PdfOperation::ReorderPages { order: vec![2, 1] },
            PdfOperation::DeletePages { pages: vec![1] },
            PdfOperation::InsertBlankPages {
                after: 0,
                count: 1,
                width_points: None,
                height_points: None,
            },
        ] {
            let kind = mover.kind();
            let error = source
                .apply(&transaction(true, vec![mover, update.clone()]))
                .unwrap_err();
            assert!(
                error
                    .message
                    .contains("after edit 1 removes annotations or moves pages"),
                "{kind:?}: {error}"
            );
        }
        let (_, receipt) = source
            .apply(&transaction(
                true,
                vec![update, remove(at(note.page, note.index))],
            ))
            .unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        let (_, receipt) = source
            .apply(&transaction(
                false,
                vec![remove(by_id(REPRESENTATIVE_NOTE_ID))],
            ))
            .unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        assert_eq!(receipt.preservation.untouched_pages, vec![1]);
    }

    /// The summary fails a removal the listing still shows and an update
    /// that does not read back, and lists an update that lost its `/AP`.
    #[test]
    fn the_summary_fails_what_the_listing_contradicts() {
        let info = |id: &str, has_appearance: bool| AnnotationInfo {
            id: Some(id.to_string()),
            kind: AnnotationKind::StickyNote,
            subtype: "Text".to_string(),
            page: 1,
            index: 0,
            rect: [0.0, 0.0, 20.0, 20.0],
            quads: Vec::new(),
            contents: None,
            author: None,
            created: None,
            modified: None,
            printed: true,
            hidden: false,
            has_appearance,
        };
        let revision = PdfRevision::of(b"r");
        let removal = |removed_from_listing: bool| {
            crate::PdfOperationOutcome::RemoveAnnotations(RemoveAnnotationsReport {
                source_revision: revision.clone(),
                output_revision: revision.clone(),
                removed: vec![AnnotationRemoval {
                    target: by_id("gone"),
                    removed: info("gone", true),
                    popup: None,
                    removed_from_listing,
                    visible_change_in_render: Some(false),
                }],
                annotations_before: 1,
                annotations_after: 0,
                note: "",
            })
        };
        let update = |updated_as_requested: bool, has_appearance: bool| {
            crate::PdfOperationOutcome::UpdateAnnotations(UpdateAnnotationsReport {
                source_revision: revision.clone(),
                output_revision: revision.clone(),
                updated: vec![AnnotationUpdateOutcome {
                    target: by_id("changed"),
                    before: info("changed", true),
                    contents_read_back: None,
                    author_read_back: None,
                    has_appearance,
                    updated_as_requested,
                }],
                note: "",
            })
        };
        let unchanged = crate::preservation::PdfPreservationReport::unchanged();
        let summary =
            |steps: &[crate::PdfOperationOutcome]| crate::transaction::summarize(steps, &unchanged);
        let clean = summary(&[removal(true), update(true, true)]);
        assert_eq!(clean.status, PdfVerificationStatus::Passed, "{clean:?}");
        let listed = summary(&[removal(false)]);
        assert_eq!(listed.annotations_not_removed, ["gone"]);
        assert_eq!(listed.status, PdfVerificationStatus::Failed);
        let unread = summary(&[update(false, true)]);
        assert_eq!(unread.annotations_not_updated, ["changed"]);
        assert_eq!(unread.status, PdfVerificationStatus::Failed);
        let stripped = summary(&[update(true, false)]);
        assert_eq!(stripped.annotations_without_appearance, ["changed"]);
        assert_eq!(stripped.status, PdfVerificationStatus::Failed);
        // What `updated_as_requested` folds: each given field, an empty
        // string read back as absent.
        let text = |value: &str| Some(value.to_string());
        assert!(reads_back(&None, &text("anything")));
        assert!(reads_back(&text("a"), &text("a")));
        assert!(!reads_back(&text("a"), &text("b")));
        assert!(!reads_back(&text("a"), &None));
        assert!(reads_back(&text(""), &None));
        assert!(!reads_back(&text(""), &text("left over")));
    }

    /// Wire shapes: an id or a page and index, and nothing else, with the
    /// message saying which two shapes are taken.
    #[test]
    fn a_target_is_an_id_or_a_position_and_nothing_else() {
        let read = |value: serde_json::Value| serde_json::from_value::<AnnotationRef>(value);
        assert_eq!(read(serde_json::json!({"id": "a"})).unwrap(), by_id("a"));
        assert_eq!(
            read(serde_json::json!({"page": 2, "index": 0})).unwrap(),
            at(2, 0)
        );
        for bad in [
            serde_json::json!({"id": "a", "page": 1}),
            serde_json::json!({"page": 1}),
            serde_json::json!({"index": 1}),
            serde_json::json!("a"),
        ] {
            let error = read(bad.clone()).unwrap_err().to_string();
            assert!(error.contains("an annotation target"), "{bad}: {error}");
        }
    }
}
