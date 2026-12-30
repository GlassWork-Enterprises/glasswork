//! Typed slide operations and the transaction driver that applies them.
//!
//! This module owns the wire enum, the revision and size guards, the
//! effective-change gate and receipt assembly. Each operation lives in its
//! own module as an apply function that patches an `ApplyContext` and
//! reports an `OpOutcome`, plus a verify function that checks the reopened
//! deck. A new operation adds its variant here and one arm to each of
//! `apply_one` and `verify_one`.
mod assertions;
mod authoring;
mod charts;
mod geometry;
mod insertion;
mod layout;
mod notes;
mod patch;
mod shapes;
mod structure;
mod tables;
mod text;
mod text_format;
mod text_replace;

use super::assertions::{evaluate, intersects};
use super::limits::MAX_TRANSACTION_OPERATIONS;
use super::parts::reachable_parts;
use super::{
    Package, Slide, SlideRect, SlidesAnchor, SlidesAssertion, SlidesAssertionResult,
    SlidesChartSpec, SlidesDocument, SlidesError, SlidesErrorKind, SlidesPreservationReport,
    SlidesRevision, LIMITS,
};
use crate::opc_package::{self, PartPatches};
pub use authoring::{SlidesImageSpec, SlidesPresetGeometry};
pub(super) use geometry::{geometry_refusal, own_transform};
pub(super) use notes::{notes_creation_refusal, rewritable_notes_body};
use patch::ApplyContext;
use serde::{Deserialize, Serialize};
pub use shapes::SlidesZOrder;
use std::collections::{BTreeMap, BTreeSet};
pub use text_format::SlidesTextAlignment;
use text_replace::TextReplacement;

// Doc comments here and on the types an operation holds are also their
// descriptions in the generated JSON schema (feature `schema`) agent tools
// send to models: name wire and inspection fields, never Rust paths.
/// One typed edit, named by `op`. Limits in backticks, such as
/// `max_table_cells`, are fields of the deck's `limits`, which inspection
/// reports.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlidesOperation {
    /// Replace a text object's text, one paragraph per line, keeping the
    /// first paragraph's and first run's formatting (or, when the first
    /// paragraph has no run, its end mark's). Text holding fields or
    /// hyperlinks refuses instead of losing them.
    SetText { anchor: SlidesAnchor, text: String },
    /// Set every run of a text object to one point size, keeping runs,
    /// fields, hyperlinks and all other character and paragraph formatting.
    /// An inherited size equal to the request is still written on each run.
    SetFontSize {
        anchor: SlidesAnchor,
        /// Points, with at most `font_size_decimals` decimal places.
        #[cfg_attr(
            feature = "schema",
            schemars(range(
                min = "crate::glass_slides::limits::MIN_FONT_SIZE",
                max = "crate::glass_slides::limits::MAX_FONT_SIZE"
            ))
        )]
        font_size: f64,
    },
    /// Move, resize or turn an object: `rect` becomes its own box, each
    /// value within `max_geometry_value`. A placeholder that inherits its
    /// box from its layout or master gets a box of its own; flips are kept.
    SetGeometry {
        anchor: SlidesAnchor,
        rect: SlideRect,
    },
    /// Remove an object from a slide. A slide with animations refuses.
    DeleteShape { anchor: SlidesAnchor },
    /// Rewrite a slide's notes as plain text, one paragraph per line. A
    /// slide without a notes part gets one when the capabilities'
    /// `speaker_notes_creation` is true; notes holding fields or hyperlinks
    /// refuse, since plain text would drop them: `replace_notes_text` edits
    /// those.
    SetNotes { part: String, text: String },
    /// Replace one match of `find` in a slide's notes with `replace`,
    /// keeping runs, fields and hyperlinks. The replacement takes the
    /// formatting of the first run the match touches. `occurrence` (1-based,
    /// in notes order) picks the match; without it `find` must match once.
    /// A match that touches a field, crosses a line break or paragraph, or
    /// spans a hyperlink and other text refuses.
    ReplaceNotesText {
        part: String,
        find: String,
        replace: String,
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
        occurrence: Option<u32>,
    },
    /// Bind a slide to an existing package layout; never fabricates a layout.
    /// A placeholder the new layout has no slot for (no placeholder of the
    /// same idx or type) keeps its position: a box it inherited becomes its
    /// own transform, and its text style falls back to the master's. The
    /// receipt's `layout_remap` lists every placeholder. A placeholder the
    /// rebind moves to a box outside the slide refuses it.
    SetLayout { part: String, layout_part: String },
    /// Remove the own transform of every shape placeholder on the slide that
    /// has a slot in its layout, so it follows the layout's or master's box
    /// again. Text and its formatting are untouched. Placeholders without a
    /// slot, pictures and graphic frames keep their box, and a box that would
    /// leave the slide refuses. When every placeholder with a box of its own
    /// keeps it, the reset refuses and names why each one kept its box.
    ResetPlaceholders { part: String },
    /// Remove a slide with its relationships and its own notes slide. The
    /// last slide, a slide in a custom show, and a slide another part links
    /// to refuse. Parts it used (media, layouts, charts) stay in the package.
    DeleteSlide { part: String },
    /// Move a slide to just after the slide part `after`, or first when
    /// `after` is omitted. A sectioned deck moves the slide into `after`'s
    /// section.
    MoveSlide {
        part: String,
        #[serde(default)]
        after: Option<String>,
    },
    /// Add a slide bound to the package layout `layout_part` just after the
    /// slide part `after`, or first when `after` is omitted. It gets one
    /// placeholder per layout placeholder except date, footer and slide
    /// number, each inheriting its box; `title` and `body` (one paragraph
    /// per entry) fill the first title and the first body, content or
    /// subtitle placeholder. `notes` adds a notes slide built from the notes
    /// master. A placeholder whose inherited box is missing or leaves the
    /// slide refuses the insertion.
    InsertSlide {
        layout_part: String,
        #[serde(default)]
        after: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Vec<String>,
        #[serde(default)]
        notes: Option<String>,
    },
    /// Copy a slide, its relationships and its own notes slide to just
    /// after the slide part `after`, or first when `after` is omitted.
    /// Layouts, pictures, media and links are shared, not copied, except
    /// that a link to the source slide itself leads to the copy. A slide
    /// with a chart, embedded object, diagram, comments, tags or any other
    /// part that belongs to one slide refuses.
    DuplicateSlide {
        part: String,
        #[serde(default)]
        after: Option<String>,
    },
    /// Add a text box on top of the slide part `part`, at `rect` (points,
    /// on the slide), one paragraph per line of `text`, which must not be
    /// empty. It has no fill or outline, wraps at its width and has no
    /// autofit. `font_size` sets every run's size; without it the text
    /// inherits the deck's default. The receipt's `created_shapes` names it.
    InsertTextBox {
        part: String,
        rect: SlideRect,
        text: String,
        /// Every run's size in points, with at most `font_size_decimals`
        /// decimal places.
        #[serde(default)]
        #[cfg_attr(
            feature = "schema",
            schemars(range(
                min = "crate::glass_slides::limits::MIN_FONT_SIZE",
                max = "crate::glass_slides::limits::MAX_FONT_SIZE"
            ))
        )]
        font_size: Option<f64>,
    },
    /// Add a rectangle, rounded rectangle or ellipse on top of the slide
    /// part `part`, at `rect` (points, on the slide), filled with `fill`
    /// (`#RRGGBB`), or the theme's accent 1 when omitted, with no outline.
    /// `text`, one paragraph per line, is centred both ways; without it the
    /// shape has an empty text body `set_text` can fill later. The receipt's
    /// `created_shapes` names it.
    InsertShape {
        part: String,
        rect: SlideRect,
        geometry: SlidesPresetGeometry,
        #[serde(default)]
        #[cfg_attr(
            feature = "schema",
            schemars(regex = "crate::glass_slides::colour::RGB_HEX_PATTERN")
        )]
        fill: Option<String>,
        #[serde(default)]
        text: Option<String>,
    },
    /// Add a PNG or JPEG picture on top of the slide part `part`, at `rect`
    /// (points, on the slide), or, without it, at its natural size (96
    /// pixels to the inch) scaled down to fit the slide and centred. The
    /// image must decode whole within `max_image_preview_bytes`,
    /// `max_image_preview_edge_pixels` and `max_image_preview_pixels`, and
    /// needs a one-line description. Its bytes become a new
    /// `ppt/media/imageN` part with an image relationship from the slide.
    /// The receipt's `created_shapes` names it; hosts record the
    /// transaction without the bytes, so such a record refuses on replay.
    InsertImage {
        part: String,
        #[serde(default)]
        rect: Option<SlideRect>,
        image: SlidesImageSpec,
    },
    /// Move an object in its slide's stacking order: `front` and `back` to
    /// the top or bottom, `forward` and `backward` one object up or down.
    /// Only its place in the shape tree changes: its XML, id and every other
    /// object stay as they were. An object already there is a no-op.
    SetZOrder {
        anchor: SlidesAnchor,
        position: SlidesZOrder,
    },
    /// Set bold, italic, colour (`#RRGGBB`) or alignment on a whole text
    /// object, keeping runs, fields, hyperlinks and every other property.
    /// Each value given is written on every run, paragraph default and end
    /// mark (alignment on every paragraph), even where it equals an
    /// inherited one; each value left out stays as it is. At least one is
    /// required. The edit is a no-op only when every element already
    /// carries every requested value itself.
    SetTextFormat {
        anchor: SlidesAnchor,
        #[serde(default)]
        bold: Option<bool>,
        #[serde(default)]
        italic: Option<bool>,
        #[serde(default)]
        #[cfg_attr(
            feature = "schema",
            schemars(regex = "crate::glass_slides::colour::RGB_HEX_PATTERN")
        )]
        color: Option<String>,
        #[serde(default)]
        alignment: Option<SlidesTextAlignment>,
    },
    /// Replace one table cell's text, one paragraph per line, keeping its
    /// first paragraph's and first run's formatting (an empty cell's end
    /// mark's). `row` and `column` are zero-based, as the object's `table`
    /// cells list them. Only a `table` object's cells can be rewritten: a merged
    /// continuation cell, or a cell whose `editable_text` is false (it holds
    /// a field or hyperlink), refuses. The cell's spans, margins, fill and
    /// edges, and every other cell, stay.
    SetTableCellText {
        anchor: SlidesAnchor,
        row: usize,
        column: usize,
        text: String,
    },
    /// Insert one blank row below a zero-based row of an unmerged table.
    /// The two rows share the original row height.
    InsertTableRow { anchor: SlidesAnchor, row: usize },
    /// Insert one blank column after a zero-based column of an unmerged table.
    /// The two columns share the original column width.
    InsertTableColumn { anchor: SlidesAnchor, column: usize },
    /// Add a table on top of the slide part `part`, at `rect` (points, on
    /// the slide, unrotated). `rows` gives each row's cell texts, one
    /// paragraph per line; every row needs the same number of cells, at
    /// least one, within `max_table_cells` cells and `max_text_bytes` of
    /// text in all. Columns share the box's width and rows its height
    /// equally; a row too short for its text is drawn at its stored
    /// height, and the preview warns, but PowerPoint and LibreOffice grow
    /// it, so give each row at least 29.2 points, PowerPoint's new-row
    /// height. Cells have no formatting of their
    /// own: the table names PowerPoint's default table style (Medium Style
    /// 2 - Accent 1) with banded rows and, when `header` is true, a header
    /// row. The preview does not draw table styles. The receipt's
    /// `created_shapes` names the table; `set_table_cell_text` edits it.
    InsertTable {
        part: String,
        rect: SlideRect,
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        rows: Vec<Vec<String>>,
        header: bool,
    },
    /// Add a chart on top of the slide part `part`, at `rect` (points, on
    /// the slide, unrotated, at least `min_chart_width` by
    /// `min_chart_height`), drawn from `chart` as a group of shapes (bars,
    /// lines or pie wedges, gridlines, axis and category labels, a title
    /// and a legend) laid out deterministically, with `chart` kept in a new
    /// tags part the group names. It is shapes, not a native chart:
    /// PowerPoint shows a group and has no Edit Data for it. The receipt's
    /// `created_shapes` names the chart; `update_chart_data` redraws it.
    InsertChart {
        part: String,
        rect: SlideRect,
        chart: SlidesChartSpec,
    },
    /// Replace a chart's data table (the `chart` of an object whose kind is
    /// `chart`) and redraw it in its current box, keeping its rotation and flips, id and
    /// name. Only its slide and its tags part change. A chart whose tags
    /// part another object also names refuses. The same table in a chart
    /// already drawn as it would be is a no-op.
    UpdateChartData {
        anchor: SlidesAnchor,
        chart: SlidesChartSpec,
    },
    /// Store a deck assertion in the presentation's tags part, after the deck's others. Its id must be new to the deck;
    /// its scope's slides and objects must be in the deck now. No slide
    /// changes. The receipt's `assertions` evaluates it.
    AddAssertion { assertion: SlidesAssertion },
    /// Remove the deck assertion `id`. No slide changes.
    RemoveAssertion { id: String },
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesTransaction {
    pub base_revision: SlidesRevision,
    #[serde(default)]
    pub actor: Option<String>,
    #[cfg_attr(
        feature = "schema",
        schemars(length(
            min = 1,
            max = "crate::glass_slides::limits::MAX_TRANSACTION_OPERATIONS"
        ))
    )]
    pub edits: Vec<SlidesOperation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlidesVerification {
    pub passed: bool,
    pub checks: Vec<String>,
    pub visual_fidelity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlidesEditReceipt {
    pub base_revision: SlidesRevision,
    pub output_revision: SlidesRevision,
    pub actor: String,
    pub preservation: SlidesPreservationReport,
    pub verification: SlidesVerification,
    /// Bounded post-state makes historical edits independent of later op code.
    pub before: Vec<Slide>,
    pub after: Vec<Slide>,
    /// Slide parts the transaction deleted; each appears in `before` only.
    #[serde(default)]
    pub removed_slides: Vec<String>,
    /// Slide parts the transaction inserted or duplicated; each appears in
    /// `after` only.
    #[serde(default)]
    pub created_slides: Vec<String>,
    /// Objects the transaction added (`insert_text_box`, `insert_shape`,
    /// `insert_image`, `insert_table`, `insert_chart`) that the output
    /// still holds, in the order they were added.
    #[serde(default)]
    pub created_shapes: Vec<SlidesAnchor>,
    /// Parts a deleted slide or its notes used, directly or through another
    /// part (a chart's workbook), that nothing reachable from the output's
    /// package root uses any more. They are kept byte-identical, not deleted.
    #[serde(default)]
    pub retained_unreferenced_parts: Vec<String>,
    /// The output's slide parts in presentation order, when the transaction
    /// added, deleted or reordered slides.
    #[serde(default)]
    pub slide_order: Option<Vec<String>>,
    /// How each `set_layout` mapped the placeholders of the slide it rebound.
    #[serde(default)]
    pub layout_remap: Vec<SlidesPlaceholderRemap>,
    /// The output's assertions this transaction may have changed the result
    /// of, evaluated against it: those whose scope names a slide it
    /// touched, created or removed (a deck scope, any slide), and those it
    /// added. Others are not evaluated; `evaluate_assertions` checks all.
    #[serde(default)]
    pub assertions: Vec<SlidesAssertionResult>,
}

/// One placeholder of a slide `set_layout` rebound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlidesPlaceholderRemap {
    pub anchor: SlidesAnchor,
    /// The new layout has a placeholder of the same idx or type. A matched
    /// placeholder without its own transform follows the new layout's box.
    pub matched: bool,
    /// The placeholder had inherited its box, and the new layout gives it no
    /// box, so the box it had is now its own transform.
    pub materialized_geometry: bool,
}

impl SlidesDocument {
    /// Compatibility adapter for the existing exact-replacement compiler.
    /// No raw patch is wire-reachable. The retained slide inventory and all
    /// untouched package parts are checked against the reopened output.
    pub fn apply_text_parts(
        &self,
        parts: BTreeMap<String, Vec<u8>>,
    ) -> Result<(Self, SlidesEditReceipt), SlidesError> {
        let source_parts: BTreeSet<_> = self
            .descriptor
            .slides
            .iter()
            .map(|slide| slide.part.clone())
            .collect();
        if parts.keys().any(|part| !source_parts.contains(part)) {
            return Err(SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                "Text replacement may patch only an existing slide part",
            ));
        }
        let patches: PartPatches = parts
            .into_iter()
            .map(|(part, bytes)| (part, Some(bytes)))
            .collect();
        // A patch set that changes nothing is not a deliverable: refuse it in
        // the verification verdict instead of writing a new version.
        let original = Package::open(&self.source, LIMITS)?;
        let changed_anything = patches
            .iter()
            .any(|(part, bytes)| original.part(part) != bytes.as_deref());
        let output =
            opc_package::save_patched(&self.source, &patches).map_err(SlidesError::from)?;
        let result = Self::open(output)?;
        let preservation = opc_package::preservation_report(&self.source, &result.source, &patches)
            .map_err(SlidesError::from)?;
        if !preservation.untouched_parts_byte_identical {
            return Err(SlidesError::new(
                SlidesErrorKind::VerificationFailed,
                "Presentation preservation verification failed",
            ));
        }
        if self.descriptor.slides.len() != result.descriptor.slides.len() {
            return Err(SlidesError::new(
                SlidesErrorKind::VerificationFailed,
                "Text replacement changed the slide inventory",
            ));
        }
        for (before, after) in self.descriptor.slides.iter().zip(&result.descriptor.slides) {
            if before.part != after.part || before.shapes.len() != after.shapes.len() {
                return Err(SlidesError::new(
                    SlidesErrorKind::VerificationFailed,
                    "Text replacement changed the object inventory",
                ));
            }
            for (before, after) in before.shapes.iter().zip(&after.shapes) {
                if before.anchor != after.anchor
                    || before.rect != after.rect
                    || before.kind != after.kind
                    || before.opaque_kind != after.opaque_kind
                    || before.image_data_url != after.image_data_url
                {
                    return Err(SlidesError::new(
                        SlidesErrorKind::VerificationFailed,
                        "Text replacement changed non-text object structure",
                    ));
                }
            }
        }
        let receipt = SlidesEditReceipt {
            base_revision: self.revision().clone(),
            output_revision: result.revision().clone(),
            actor: "GlassWork".into(),
            preservation,
            verification: SlidesVerification {
                passed: changed_anything,
                checks: if changed_anything {
                    vec![
                        "Patched slide XML reopened".into(),
                        "Slide and object identities, geometry, and media matched".into(),
                        "Untouched compressed package parts matched".into(),
                    ]
                } else {
                    vec!["transaction changed nothing: the patch set is empty or byte-identical to the source".into()]
                },
                visual_fidelity: "unverified_in_powerpoint".into(),
            },
            before: self
                .descriptor
                .slides
                .iter()
                .filter(|slide| patches.contains_key(&slide.part))
                .map(receipt_slide)
                .collect(),
            after: result
                .descriptor
                .slides
                .iter()
                .filter(|slide| patches.contains_key(&slide.part))
                .map(receipt_slide)
                .collect(),
            removed_slides: Vec::new(),
            created_slides: Vec::new(),
            created_shapes: Vec::new(),
            retained_unreferenced_parts: Vec::new(),
            slide_order: None,
            layout_remap: Vec::new(),
            assertions: affected_assertions(self, &result, &patches.keys().cloned().collect()),
        };
        Ok((result, receipt))
    }

    /// Apply a typed, revision-bound transaction and return the written
    /// document plus its verification receipt. Operations that set the exact
    /// current value (text, geometry, notes, layout, or a font size every
    /// run already carries explicitly) are true no-ops: they
    /// are skipped so the touched parts stay byte-identical, and the
    /// effective-change gate below fails verification closed when nothing
    /// changed instead of shipping an empty edit.
    pub fn apply(
        &self,
        transaction: &SlidesTransaction,
    ) -> Result<(Self, SlidesEditReceipt), SlidesError> {
        if &transaction.base_revision != self.revision() {
            return Err(SlidesError::new(
                SlidesErrorKind::StaleRevision,
                "Slides transaction is stale; reload and inspect the current revision",
            ));
        }
        if transaction.edits.is_empty() || transaction.edits.len() > MAX_TRANSACTION_OPERATIONS {
            return Err(SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                format!("A slides transaction requires 1–{MAX_TRANSACTION_OPERATIONS} operations"),
            ));
        }
        let mut context = ApplyContext::open(&self.source)?;
        let mut verified = Verified::new(self);
        // Each operation applies to the deck as the earlier ones left it:
        // the source, then the reopened post-state of the last operation
        // that changed something (`reopened`). A changed operation's
        // post-state is reopened only when a later operation needs it, and
        // it is verified against that reopening; the last changed operation
        // is verified against the saved output instead, the one reopening
        // every transaction ends with anyway.
        let mut reopened: Option<Self> = None;
        let mut pending: Option<Pending> = None;
        for operation in &transaction.edits {
            if let Some(changed) = pending.take() {
                let after = Self::open(context.patched_bytes()?)?;
                verified.record(changed, &after, self)?;
                reopened = Some(after);
            }
            let current = reopened.as_ref().unwrap_or(self);
            if let OpOutcome::Changed(outcome) = apply_one(&mut context, current, operation)? {
                pending = Some(Pending {
                    operation,
                    before: reopened.take(),
                    outcome,
                });
            }
        }
        // Effective-change gate: patches that net out to byte-identical parts
        // are not a deliverable. Only genuinely changed parts are saved, and
        // the verification verdict refuses the transaction when nothing
        // changed, so the session's admission gate can fail closed.
        let effective = context.effective_patches();
        let changed_anything = !effective.is_empty();
        let output =
            opc_package::save_patched(&self.source, &effective).map_err(SlidesError::from)?;
        let preservation = opc_package::preservation_report(&self.source, &output, &effective)
            .map_err(SlidesError::from)?;
        if !preservation.untouched_parts_byte_identical {
            return Err(SlidesError::new(
                SlidesErrorKind::VerificationFailed,
                "Untouched presentation parts changed during save",
            ));
        }
        let result = Self::open(output)?;
        if let Some(changed) = pending {
            verified.record(changed, &result, self)?;
        }
        let Verified {
            touched_slides,
            removed_slides,
            created_slides,
            created_shapes: added_shapes,
            layout_remap,
            expected,
            expected_order,
            mut checks,
        } = verified;
        if order(&result) != expected_order {
            return Err(SlidesError::new(
                SlidesErrorKind::VerificationFailed,
                "Final saved slide order differs from its verified post-state",
            ));
        }
        let retained_unreferenced_parts =
            retained_unreferenced(&self.source, &result, &preservation.parts_removed)?;
        for (part, expected) in &expected {
            if result
                .descriptor
                .slides
                .iter()
                .find(|slide| &slide.part == part)
                != Some(expected)
            {
                return Err(SlidesError::new(
                    SlidesErrorKind::VerificationFailed,
                    "Final saved slide differs from its verified post-state",
                ));
            }
        }
        checks.push("All untouched compressed package parts are byte-identical".into());
        if !retained_unreferenced_parts.is_empty() {
            checks.push(format!(
                "Retained unreferenced parts a deleted slide used: {}",
                retained_unreferenced_parts.join(", ")
            ));
        }
        let slide_order = (order(&result) != order(self)).then(|| order(&result));
        // An object added and then deleted, or whose slide was deleted, is
        // not in the output; an id reused after such a deletion is listed once.
        let mut created_shapes = Vec::new();
        for anchor in added_shapes {
            if result.shape(&anchor).is_ok() && !created_shapes.contains(&anchor) {
                created_shapes.push(anchor);
            }
        }
        let receipt = SlidesEditReceipt {
            base_revision: self.revision().clone(),
            output_revision: result.revision().clone(),
            actor: transaction
                .actor
                .clone()
                .unwrap_or_else(|| "GlassWork".into()),
            preservation,
            verification: SlidesVerification {
                passed: changed_anything,
                checks: if changed_anything {
                    checks
                } else {
                    vec!["transaction changed nothing: every patched part is byte-identical to the source".into()]
                },
                visual_fidelity: "unverified_in_powerpoint".into(),
            },
            before: self
                .descriptor
                .slides
                .iter()
                .filter(|slide| touched_slides.contains(&slide.part))
                .map(receipt_slide)
                .collect(),
            after: result
                .descriptor
                .slides
                .iter()
                .filter(|slide| touched_slides.contains(&slide.part))
                .map(receipt_slide)
                .collect(),
            removed_slides,
            created_slides,
            created_shapes,
            retained_unreferenced_parts,
            slide_order,
            layout_remap,
            assertions: affected_assertions(self, &result, &touched_slides),
        };
        Ok((result, receipt))
    }
}

/// The assertions of `output` an edit of `source` touching the slides
/// `touched` may have changed the result of, evaluated against `output`:
/// those whose scope names a touched slide, and those `source` lacked as
/// they are. Evaluating only these keeps an edit's cost in what it touched.
fn affected_assertions(
    source: &SlidesDocument,
    output: &SlidesDocument,
    touched: &BTreeSet<String>,
) -> Vec<SlidesAssertionResult> {
    output
        .descriptor
        .assertions
        .iter()
        .filter(|assertion| {
            intersects(&assertion.scope, touched)
                || !source.descriptor.assertions.contains(assertion)
        })
        .map(|assertion| evaluate(output, assertion))
        .collect()
}

/// The document's slide parts in presentation order.
fn order(document: &SlidesDocument) -> Vec<String> {
    document
        .descriptor
        .slides
        .iter()
        .map(|slide| slide.part.clone())
        .collect()
}

/// Parts `source` reached from its package root that are still in `output`
/// but that nothing `output` reaches from its root uses any more: what the
/// removed parts used, directly or through another part (a chart's
/// embedded workbook). Parts no live chain reached before stay unreported.
fn retained_unreferenced(
    source: &[u8],
    output: &SlidesDocument,
    removed: &[String],
) -> Result<Vec<String>, SlidesError> {
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    let source = Package::open(source, LIMITS)?;
    let output = Package::open(output.source_bytes(), LIMITS)?;
    let live = reachable_parts(&output)?;
    Ok(reachable_parts(&source)?
        .into_iter()
        .filter(|part| output.has_part(part) && !live.contains(part))
        .collect())
}

/// What applying one operation did.
enum OpOutcome {
    /// The operation asked for the value the deck already holds. Nothing was
    /// written, so it is neither verified nor counted as a check.
    Skipped,
    /// Parts were rewritten; see `Changed`.
    Changed(Changed),
}

/// What a changed operation rewrote. Each touched slide's reopened
/// post-state is verified and reported in the receipt, with `note` appended
/// to the operation's check when the edit did more than its name says.
struct Changed {
    touched_slides: Vec<String>,
    /// Slides the operation deleted; verified absent, not re-read.
    removed_slides: Vec<String>,
    /// Slides the operation added; also touched, so re-read.
    created_slides: Vec<String>,
    /// Objects the operation added; their slides are touched.
    created_shapes: Vec<SlidesAnchor>,
    /// `set_layout`'s placeholder mapping; empty for other operations.
    layout_remap: Vec<SlidesPlaceholderRemap>,
    note: Option<String>,
}

impl OpOutcome {
    fn changed(slide_part: &str) -> Self {
        Self::noted(slide_part, None)
    }

    /// One slide rewritten, with `note` on its check.
    fn noted(slide_part: &str, note: Option<String>) -> Self {
        Self::Changed(Changed {
            touched_slides: vec![slide_part.to_owned()],
            removed_slides: Vec::new(),
            created_slides: Vec::new(),
            created_shapes: Vec::new(),
            layout_remap: Vec::new(),
            note,
        })
    }

    fn created(slide_part: String, note: String) -> Self {
        Self::Changed(Changed {
            touched_slides: vec![slide_part.clone()],
            removed_slides: Vec::new(),
            created_slides: vec![slide_part],
            created_shapes: Vec::new(),
            layout_remap: Vec::new(),
            note: Some(note),
        })
    }

    /// This outcome with `suffix` appended to its note.
    fn with_note_suffix(self, suffix: String) -> Self {
        match self {
            Self::Changed(mut changed) => {
                changed.note = Some(changed.note.unwrap_or_default() + &suffix);
                Self::Changed(changed)
            }
            Self::Skipped => Self::Skipped,
        }
    }

    /// A deck-level change that rewrites no slide, with `note` on its check.
    fn deck(note: String) -> Self {
        Self::Changed(Changed {
            touched_slides: Vec::new(),
            removed_slides: Vec::new(),
            created_slides: Vec::new(),
            created_shapes: Vec::new(),
            layout_remap: Vec::new(),
            note: Some(note),
        })
    }

    /// An object added to the slide the anchor names.
    fn shape_created(anchor: SlidesAnchor, note: String) -> Self {
        Self::Changed(Changed {
            touched_slides: vec![anchor.part.clone()],
            removed_slides: Vec::new(),
            created_slides: Vec::new(),
            created_shapes: vec![anchor],
            layout_remap: Vec::new(),
            note: Some(note),
        })
    }
}

/// A changed operation waiting for the reopened deck it is verified on.
struct Pending<'t> {
    operation: &'t SlidesOperation,
    /// The deck it was applied to; `None` for the source document.
    before: Option<SlidesDocument>,
    outcome: Changed,
}

/// What the verified operations of a transaction add up to: the slides
/// they touched, removed and created, and each touched slide's verified
/// post-state and the slide order, which the saved output must match.
struct Verified {
    touched_slides: BTreeSet<String>,
    removed_slides: Vec<String>,
    created_slides: Vec<String>,
    created_shapes: Vec<SlidesAnchor>,
    layout_remap: Vec<SlidesPlaceholderRemap>,
    expected: BTreeMap<String, Slide>,
    expected_order: Vec<String>,
    checks: Vec<String>,
}

impl Verified {
    fn new(source: &SlidesDocument) -> Self {
        Self {
            touched_slides: BTreeSet::new(),
            removed_slides: Vec::new(),
            created_slides: Vec::new(),
            created_shapes: Vec::new(),
            layout_remap: Vec::new(),
            expected: BTreeMap::new(),
            expected_order: order(source),
            checks: Vec::new(),
        }
    }

    /// Verify `pending` against `after`, the deck reopened with it applied,
    /// and record what it did. `source` stands in for a `before` of `None`.
    fn record(
        &mut self,
        pending: Pending,
        after: &SlidesDocument,
        source: &SlidesDocument,
    ) -> Result<(), SlidesError> {
        let Pending {
            operation,
            before,
            outcome,
        } = pending;
        verify_one(after, before.as_ref().unwrap_or(source), operation)?;
        self.expected_order = order(after);
        for part in outcome.removed_slides {
            self.expected.remove(&part);
            self.touched_slides.insert(part.clone());
            // A slide this transaction added and then deleted was never
            // in the source: it is neither created nor removed.
            if let Some(at) = self
                .created_slides
                .iter()
                .position(|created| *created == part)
            {
                self.created_slides.remove(at);
            } else {
                self.removed_slides.push(part);
            }
        }
        self.created_slides.extend(outcome.created_slides);
        self.created_shapes.extend(outcome.created_shapes);
        self.layout_remap.extend(outcome.layout_remap);
        for part in outcome.touched_slides {
            let post_slide = after
                .descriptor
                .slides
                .iter()
                .find(|slide| slide.part == part)
                .ok_or_else(|| {
                    SlidesError::new(
                        SlidesErrorKind::VerificationFailed,
                        "Edited slide failed to reopen",
                    )
                })?;
            self.expected.insert(part.clone(), post_slide.clone());
            self.touched_slides.insert(part);
        }
        self.checks.push(format!(
            "Operation {}: reopened post-state matched{}",
            self.checks.len() + 1,
            outcome
                .note
                .map(|note| format!("; {note}"))
                .unwrap_or_default()
        ));
        Ok(())
    }
}

/// Apply one operation to the in-progress package. `current` is the
/// document as the earlier operations in the transaction left it.
fn apply_one(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    operation: &SlidesOperation,
) -> Result<OpOutcome, SlidesError> {
    match operation {
        SlidesOperation::SetText { anchor, text } => text::set_text(context, current, anchor, text),
        SlidesOperation::SetFontSize { anchor, font_size } => {
            text::set_font_size(context, current, anchor, *font_size)
        }
        SlidesOperation::SetGeometry { anchor, rect } => {
            geometry::set_geometry(context, current, anchor, rect)
        }
        SlidesOperation::DeleteShape { anchor } => shapes::delete_shape(context, current, anchor),
        SlidesOperation::SetNotes { part, text } => notes::set_notes(context, current, part, text),
        SlidesOperation::ReplaceNotesText {
            part,
            find,
            replace,
            occurrence,
        } => notes::replace_notes_text(
            context,
            current,
            part,
            &TextReplacement {
                find,
                replace,
                occurrence: *occurrence,
            },
        ),
        SlidesOperation::SetLayout { part, layout_part } => {
            layout::set_layout(context, current, part, layout_part)
        }
        SlidesOperation::ResetPlaceholders { part } => {
            layout::reset_placeholders(context, current, part)
        }
        SlidesOperation::DeleteSlide { part } => structure::delete_slide(context, current, part),
        SlidesOperation::MoveSlide { part, after } => {
            structure::move_slide(context, current, part, after.as_deref())
        }
        SlidesOperation::InsertSlide {
            layout_part,
            after,
            title,
            body,
            notes,
        } => insertion::insert_slide(
            context,
            current,
            layout_part,
            after.as_deref(),
            &insertion::SlideContent {
                title: title.as_deref(),
                body,
                notes: notes.as_deref(),
            },
        ),
        SlidesOperation::DuplicateSlide { part, after } => {
            insertion::duplicate_slide(context, current, part, after.as_deref())
        }
        SlidesOperation::InsertTextBox {
            part,
            rect,
            text,
            font_size,
        } => authoring::insert_text_box(
            context,
            current,
            part,
            &authoring::TextBox {
                rect,
                text,
                font_size: *font_size,
            },
        ),
        SlidesOperation::InsertShape {
            part,
            rect,
            geometry,
            fill,
            text,
        } => authoring::insert_shape(
            context,
            current,
            part,
            &authoring::PresetShape {
                rect,
                geometry: *geometry,
                fill: fill.as_deref(),
                text: text.as_deref(),
            },
        ),
        SlidesOperation::InsertImage { part, rect, image } => authoring::insert_image(
            context,
            current,
            part,
            &authoring::Picture {
                rect: rect.as_ref(),
                image,
            },
        ),
        SlidesOperation::SetZOrder { anchor, position } => {
            shapes::set_z_order(context, current, anchor, *position)
        }
        SlidesOperation::SetTextFormat {
            anchor,
            bold,
            italic,
            color,
            alignment,
        } => text_format::set_text_format(
            context,
            current,
            anchor,
            &text_format::TextFormat {
                bold: *bold,
                italic: *italic,
                color: color.as_deref(),
                alignment: *alignment,
            },
        ),
        SlidesOperation::InsertTableRow { anchor, row } => {
            tables::insert_band(context, current, anchor, *row, false)
        }
        SlidesOperation::InsertTableColumn { anchor, column } => {
            tables::insert_band(context, current, anchor, *column, true)
        }
        SlidesOperation::SetTableCellText {
            anchor,
            row,
            column,
            text,
        } => tables::set_table_cell_text(
            context,
            current,
            anchor,
            &tables::CellText {
                row: *row,
                column: *column,
                text,
            },
        ),
        SlidesOperation::InsertTable {
            part,
            rect,
            rows,
            header,
        } => tables::insert_table(
            context,
            current,
            part,
            &tables::NewTable {
                rect,
                rows,
                header: *header,
            },
        ),
        SlidesOperation::InsertChart { part, rect, chart } => {
            charts::insert_chart(context, current, part, &charts::NewChart { rect, chart })
        }
        SlidesOperation::UpdateChartData { anchor, chart } => {
            charts::update_chart_data(context, current, anchor, chart)
        }
        SlidesOperation::AddAssertion { assertion } => {
            assertions::add_assertion(context, current, assertion)
        }
        SlidesOperation::RemoveAssertion { id } => assertions::remove_assertion(context, id),
    }
}

/// Check that `document`, reopened after `operation`, holds the requested
/// edit. `current` is the document the operation was applied to.
fn verify_one(
    document: &SlidesDocument,
    current: &SlidesDocument,
    operation: &SlidesOperation,
) -> Result<(), SlidesError> {
    let passed = match operation {
        SlidesOperation::SetText { anchor, text } => text::verify_set_text(document, anchor, text)?,
        SlidesOperation::SetFontSize { anchor, font_size } => {
            text::verify_set_font_size(document, current, anchor, *font_size)?
        }
        SlidesOperation::SetGeometry { anchor, rect } => {
            geometry::verify_set_geometry(document, current, anchor, rect)?
        }
        SlidesOperation::DeleteShape { anchor } => shapes::verify_delete_shape(document, anchor)?,
        SlidesOperation::SetNotes { part, text } => {
            notes::verify_set_notes(document, current, part, text)?
        }
        SlidesOperation::ReplaceNotesText {
            part,
            find,
            replace,
            occurrence,
        } => notes::verify_replace_notes_text(
            document,
            current,
            part,
            &TextReplacement {
                find,
                replace,
                occurrence: *occurrence,
            },
        )?,
        SlidesOperation::SetLayout { part, layout_part } => {
            layout::verify_set_layout(document, current, part, layout_part)?
        }
        SlidesOperation::ResetPlaceholders { part } => {
            layout::verify_reset_placeholders(document, current, part)?
        }
        SlidesOperation::DeleteSlide { part } => {
            structure::verify_delete_slide(document, current, part)?
        }
        SlidesOperation::MoveSlide { part, after } => {
            structure::verify_move_slide(document, current, part, after.as_deref())?
        }
        SlidesOperation::InsertSlide {
            layout_part,
            after,
            title,
            body,
            notes,
        } => insertion::verify_insert_slide(
            document,
            current,
            layout_part,
            after.as_deref(),
            &insertion::SlideContent {
                title: title.as_deref(),
                body,
                notes: notes.as_deref(),
            },
        )?,
        SlidesOperation::DuplicateSlide { part, after } => {
            insertion::verify_duplicate_slide(document, current, part, after.as_deref())?
        }
        SlidesOperation::InsertTextBox {
            part,
            rect,
            text,
            font_size,
        } => authoring::verify_insert_text_box(
            document,
            current,
            part,
            &authoring::TextBox {
                rect,
                text,
                font_size: *font_size,
            },
        )?,
        SlidesOperation::InsertShape {
            part,
            rect,
            geometry,
            fill,
            text,
        } => authoring::verify_insert_shape(
            document,
            current,
            part,
            &authoring::PresetShape {
                rect,
                geometry: *geometry,
                fill: fill.as_deref(),
                text: text.as_deref(),
            },
        )?,
        SlidesOperation::InsertImage { part, rect, image } => authoring::verify_insert_image(
            document,
            current,
            part,
            &authoring::Picture {
                rect: rect.as_ref(),
                image,
            },
        )?,
        SlidesOperation::SetZOrder { anchor, position } => {
            shapes::verify_set_z_order(document, current, anchor, *position)?
        }
        SlidesOperation::SetTextFormat {
            anchor,
            bold,
            italic,
            color,
            alignment,
        } => text_format::verify_set_text_format(
            document,
            current,
            anchor,
            &text_format::TextFormat {
                bold: *bold,
                italic: *italic,
                color: color.as_deref(),
                alignment: *alignment,
            },
        )?,
        SlidesOperation::InsertTableRow { anchor, row } => {
            tables::verify_insert_band(document, current, anchor, *row, false)?
        }
        SlidesOperation::InsertTableColumn { anchor, column } => {
            tables::verify_insert_band(document, current, anchor, *column, true)?
        }
        SlidesOperation::SetTableCellText {
            anchor,
            row,
            column,
            text,
        } => tables::verify_set_table_cell_text(
            document,
            current,
            anchor,
            &tables::CellText {
                row: *row,
                column: *column,
                text,
            },
        )?,
        SlidesOperation::InsertTable {
            part,
            rect,
            rows,
            header,
        } => tables::verify_insert_table(
            document,
            current,
            part,
            &tables::NewTable {
                rect,
                rows,
                header: *header,
            },
        )?,
        SlidesOperation::InsertChart { part, rect, chart } => {
            charts::verify_insert_chart(document, current, part, &charts::NewChart { rect, chart })?
        }
        SlidesOperation::UpdateChartData { anchor, chart } => {
            charts::verify_update_chart_data(document, current, anchor, chart)?
        }
        SlidesOperation::AddAssertion { assertion } => {
            assertions::verify_add_assertion(document, current, assertion)?
        }
        SlidesOperation::RemoveAssertion { id } => {
            assertions::verify_remove_assertion(document, current, id)?
        }
    };
    if passed {
        Ok(())
    } else {
        Err(SlidesError::new(
            SlidesErrorKind::VerificationFailed,
            "Saved presentation does not contain the requested edit",
        ))
    }
}

/// The slide an operation names; every operation resolves it first.
fn find_slide<'a>(document: &'a SlidesDocument, part: &str) -> Result<&'a Slide, SlidesError> {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .ok_or_else(|| document.stale_anchor(part, "Slide anchor is stale"))
}

/// Receipts retain stable source-part references, not duplicated image blobs,
/// the search-only `retained_text`, a table's cell model (`table`), a
/// group's or chart's `members`, a chart's table (`chart`) or the slide's
/// `comments`, which run to megabytes at `max_table_cells`, the member
/// budget, the chart bounds and `max_deck_comments`. A chart edit's check
/// names the table's kind and size.
fn receipt_slide(slide: &Slide) -> Slide {
    let mut snapshot = slide.clone();
    snapshot.comments = Vec::new();
    for shape in &mut snapshot.shapes {
        shape.image_data_url = None;
        shape.retained_text = String::new();
        shape.table = None;
        shape.members = Vec::new();
        shape.chart = None;
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::{OpOutcome, Pending, Verified};
    use crate::glass_slides::{SlidesDocument, SlidesErrorKind, SlidesOperation};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");

    /// Recording a changed operation verifies it on the deck it is given:
    /// a deck without the edit refuses. `apply` records the last changed
    /// operation on the saved output, so this is that output's check.
    #[test]
    fn recording_an_operation_refuses_a_deck_without_its_edit() {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let slide = &source.descriptor().slides[0];
        let anchor = slide
            .shapes
            .iter()
            .find(|shape| shape.editable_text)
            .unwrap()
            .anchor
            .clone();
        let operation = SlidesOperation::SetText {
            anchor,
            text: "Never applied".into(),
        };
        let OpOutcome::Changed(outcome) = OpOutcome::changed(&slide.part) else {
            unreachable!("a changed outcome")
        };
        let pending = Pending {
            operation: &operation,
            before: None,
            outcome,
        };
        let error = Verified::new(&source)
            .record(pending, &source, &source)
            .unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::VerificationFailed);
    }
}
