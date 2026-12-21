use super::*;

// ---------------------------------------------------------------------------
// Annotations
// ---------------------------------------------------------------------------
//
// Real `/Annots` entries on retained pages — sticky notes, text markups,
// boxes and links — created through pdfium, keyed by `/NM`, and verified on
// the saved bytes. What "verified" means here was measured (2026-09-07),
// not assumed: pdfium-render never writes an appearance stream itself, so a
// bare create → save ships square, markup and sticky-note annotations with
// no `/AP` (0 in the saved bytes), which a strict viewer draws nothing for;
// only the stamp gets one, built by pdfium at the first object append.
// Rendering each touched page once before saving makes
// pdfium's own generator write `/AP` into the annotation dictionaries, and
// the save persists them (`annotation_appearance_matrix_is_measured` is the
// standing record). Colour setters must run before any appearance exists —
// `FPDFAnnot_SetColor` refuses afterwards and the crate then falls into an
// `FPDF_PAGEOBJECT` pun over the annotation handle — so every colour is set
// in one helper, before the render, and a source lock keeps it there.

/// Side of a sticky note's icon, in points.
const NOTE_ICON_SIZE: f32 = 20.0;

/// Every annotation GlassWork creates carries `/NM = "glasswork-<uuid>"`, so
/// a receipt can find it again in the reopened output and a reader can
/// address it after other annotations are deleted; an `/Annots` index
/// shifts, a name does not.
pub(crate) const ANNOTATION_ID_PREFIX: &str = "glasswork-";

fn default_author() -> String {
    "GlassWork".to_string()
}

fn default_opacity() -> f32 {
    1.0
}

fn default_note_color() -> [u8; 3] {
    [255, 220, 60]
}

fn default_text_color() -> [u8; 3] {
    [0, 0, 0]
}

fn default_square_color() -> [u8; 3] {
    [220, 0, 0]
}

fn default_annotation_stroke_width() -> f32 {
    1.0
}

/// A `/Text` annotation: a comment icon a viewer opens into a popup.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct StickyNoteOp {
    /// 1-based page number.
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    /// `[x, y]` of the icon's bottom-left corner; the icon is 20×20pt.
    pub at: [f32; 2],
    pub contents: String,
    #[serde(default = "default_author")]
    pub author: String,
    #[serde(default = "default_note_color")]
    pub color: [u8; 3],
}

/// Text drawn inside a box. Stored as a `/Stamp` carrying a real text object
/// — the one route where pdfium builds an appearance with font resources —
/// not as an editable `/FreeText`, whose default-appearance string the
/// C API cannot set. The text is not in the page's selectable text layer.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct FreeTextOp {
    /// 1-based page number.
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    pub rect: [f32; 4],
    pub contents: String,
    #[serde(default = "default_font_size")]
    pub size: f32,
    #[serde(default = "default_author")]
    pub author: String,
    #[serde(default = "default_text_color")]
    pub color: [u8; 3],
}

/// A highlight, underline or strikeout over text. Target either `text`
/// (found on the page; `occurrence` disambiguates, 1-based) or explicit
/// `rects` — one, never both.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct TextMarkupOp {
    /// 1-based page number.
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub occurrence: Option<usize>,
    #[serde(default)]
    pub rects: Option<Vec<[f32; 4]>>,
    /// Defaults per kind: highlight yellow, underline and strikeout red.
    #[serde(default)]
    pub color: Option<[u8; 3]>,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub contents: Option<String>,
    #[serde(default = "default_author")]
    pub author: String,
}

/// A stroked (optionally filled) box annotation.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct SquareOp {
    /// 1-based page number.
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    pub rect: [f32; 4],
    #[serde(default = "default_square_color")]
    pub color: [u8; 3],
    #[serde(default)]
    pub fill: bool,
    /// Only `1.0` is accepted: pdfium's C API exposes no border setter, and
    /// its generator draws the spec default of 1pt. Refused rather than
    /// silently drawn at the wrong width.
    #[serde(default = "default_annotation_stroke_width")]
    pub stroke_width: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub contents: Option<String>,
    #[serde(default = "default_author")]
    pub author: String,
}

/// A clickable area opening an external URL. Internal page targets are
/// refused: pdfium's C API offers `FPDFAnnot_SetURI` only, no destination
/// setter, and a `/Dest` needs a named destination the API cannot create.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct LinkOp {
    /// 1-based page number.
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    pub rect: [f32; 4],
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page_target: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
// `deny_unknown_fields` for the schema, as on `OverlayOp`.
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnnotationOp {
    StickyNote(StickyNoteOp),
    FreeText(FreeTextOp),
    Highlight(TextMarkupOp),
    Underline(TextMarkupOp),
    Strikeout(TextMarkupOp),
    Square(SquareOp),
    Link(LinkOp),
}

impl AnnotationOp {
    pub(crate) fn page(&self) -> u32 {
        match self {
            Self::StickyNote(op) => op.page,
            Self::FreeText(op) => op.page,
            Self::Highlight(op) | Self::Underline(op) | Self::Strikeout(op) => op.page,
            Self::Square(op) => op.page,
            Self::Link(op) => op.page,
        }
    }

    fn kind(&self) -> AnnotationKind {
        match self {
            Self::StickyNote(_) => AnnotationKind::StickyNote,
            Self::FreeText(_) => AnnotationKind::FreeText,
            Self::Highlight(_) => AnnotationKind::Highlight,
            Self::Underline(_) => AnnotationKind::Underline,
            Self::Strikeout(_) => AnnotationKind::Strikeout,
            Self::Square(_) => AnnotationKind::Square,
            Self::Link(_) => AnnotationKind::Link,
        }
    }
}

/// What an annotation is, in GlassPDF's vocabulary. `free_text` names the
/// op that creates a stamp carrying text; a stamp read back from a file
/// reports `stamp`, because that is what the file says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AnnotationKind {
    StickyNote,
    FreeText,
    Highlight,
    Underline,
    Strikeout,
    Squiggly,
    Square,
    Circle,
    Link,
    Stamp,
    Ink,
    Popup,
    Widget,
    Other,
}

impl AnnotationKind {
    pub(in super::super) fn from_pdfium(annotation_type: PdfPageAnnotationType) -> Self {
        match annotation_type {
            PdfPageAnnotationType::Text => Self::StickyNote,
            PdfPageAnnotationType::FreeText => Self::FreeText,
            PdfPageAnnotationType::Highlight => Self::Highlight,
            PdfPageAnnotationType::Underline => Self::Underline,
            PdfPageAnnotationType::Strikeout => Self::Strikeout,
            PdfPageAnnotationType::Squiggly => Self::Squiggly,
            PdfPageAnnotationType::Square => Self::Square,
            PdfPageAnnotationType::Circle => Self::Circle,
            PdfPageAnnotationType::Link => Self::Link,
            PdfPageAnnotationType::Stamp => Self::Stamp,
            PdfPageAnnotationType::Ink => Self::Ink,
            PdfPageAnnotationType::Popup => Self::Popup,
            PdfPageAnnotationType::Widget | PdfPageAnnotationType::XfaWidget => Self::Widget,
            _ => Self::Other,
        }
    }
}

/// The PDF `/Subtype` name for an annotation type — what the file says,
/// spelled the way the specification spells it.
pub(in super::super) fn subtype_name(annotation_type: PdfPageAnnotationType) -> String {
    match annotation_type {
        PdfPageAnnotationType::Text => "Text".to_string(),
        PdfPageAnnotationType::FreeText => "FreeText".to_string(),
        PdfPageAnnotationType::Highlight => "Highlight".to_string(),
        PdfPageAnnotationType::Underline => "Underline".to_string(),
        PdfPageAnnotationType::Strikeout => "StrikeOut".to_string(),
        PdfPageAnnotationType::Squiggly => "Squiggly".to_string(),
        PdfPageAnnotationType::Square => "Square".to_string(),
        PdfPageAnnotationType::Circle => "Circle".to_string(),
        PdfPageAnnotationType::Link => "Link".to_string(),
        PdfPageAnnotationType::Stamp => "Stamp".to_string(),
        PdfPageAnnotationType::Ink => "Ink".to_string(),
        PdfPageAnnotationType::Popup => "Popup".to_string(),
        PdfPageAnnotationType::Widget => "Widget".to_string(),
        PdfPageAnnotationType::Polyline => "PolyLine".to_string(),
        PdfPageAnnotationType::FileAttachment => "FileAttachment".to_string(),
        PdfPageAnnotationType::PrinterMark => "PrinterMark".to_string(),
        PdfPageAnnotationType::TrapNet => "TrapNet".to_string(),
        PdfPageAnnotationType::ThreeD => "3D".to_string(),
        PdfPageAnnotationType::RichMedia => "RichMedia".to_string(),
        PdfPageAnnotationType::XfaWidget => "Widget".to_string(),
        PdfPageAnnotationType::Redacted => "Redact".to_string(),
        other => format!("{other:?}"),
    }
}

/// One annotation as it exists in a file. `id` is `/NM`, null when the
/// file did not set one; such annotations are addressed by page and index.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AnnotationInfo {
    pub id: Option<String>,
    pub kind: AnnotationKind,
    pub subtype: String,
    /// 1-based.
    pub page: u32,
    /// Position in the page's `/Annots`; shifts when annotations are removed.
    pub index: usize,
    /// `[left, bottom, right, top]` in PDF points.
    pub rect: [f32; 4],
    /// QuadPoints as stored, `[x1, y1, x2, y2, x3, y3, x4, y4]` per quad.
    pub quads: Vec<[f32; 8]>,
    pub contents: Option<String>,
    /// `/T`, the author.
    pub author: Option<String>,
    pub created: Option<String>,
    pub modified: Option<String>,
    pub printed: bool,
    pub hidden: bool,
    /// Whether the normal appearance stream parses to at least one drawable
    /// object. Read from freshly opened bytes — every path adapter, `inspect`
    /// and the receipt do that — false means a strict viewer draws nothing
    /// for it. On a handle whose page was rendered first, pdfium's generator
    /// has already filled in-memory `/AP` entries the bytes may lack, so the
    /// answer is then "pdfium can draw it", not "the file carries it".
    pub has_appearance: bool,
}

/// The measured answer to "can a viewer see it", on the saved bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AnnotationVisibility {
    /// The annotation's rectangle changed colour against the source render.
    Visible,
    NotVisible,
    /// No appearance is expected; `reason` names what was checked instead.
    NotApplicable {
        reason: String,
    },
    /// The check could not run. Never a pass.
    Unverified {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AnnotationOutcome {
    pub id: String,
    pub kind: AnnotationKind,
    /// The `/Subtype` read back from the saved file.
    pub subtype: String,
    pub page: u32,
    pub index: usize,
    pub rect: [f32; 4],
    pub quads: Vec<[f32; 8]>,
    pub contents_read_back: Option<String>,
    pub author_read_back: Option<String>,
    pub has_appearance: bool,
    pub visible_in_render: AnnotationVisibility,
    /// `free_text` only: whether the placed glyphs sit inside `rect`.
    pub text_fits: Option<bool>,
    /// `link` only: the target pdfium reads back from the saved page.
    pub link_read_back: Option<super::PdfLinkTarget>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AnnotateReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub annotations: Vec<AnnotationOutcome>,
    pub annotations_before: usize,
    pub annotations_after: usize,
    pub note: &'static str,
}

/// Whether the annotate path renders each touched page before saving. The
/// shipped path always does; the matrix test measures both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreSaveRender {
    /// Only the appearance matrix test takes this branch.
    #[cfg_attr(not(test), allow(dead_code))]
    Skip,
    Render,
}

/// One annotation resolved to page geometry before anything is written.
struct PlannedAnnotation<'op> {
    op: &'op AnnotationOp,
    page: u32,
    index: PdfPageIndex,
    /// `[left, bottom, right, top]` the annotation will occupy.
    rect: [f32; 4],
    /// Acrobat-order quads for text markups; empty otherwise.
    quads: Vec<[f32; 8]>,
}

/// What creation learned about one annotation before the save.
struct CreatedAnnotation {
    id: String,
    text_fits: Option<bool>,
}

impl PdfDocument {
    /// Add annotations, returning the new document and what was verified in
    /// it. `self` is untouched.
    pub fn annotate(
        &self,
        ops: &[AnnotationOp],
    ) -> Result<(PdfDocument, AnnotateReport), PdfError> {
        self.annotate_with(ops, PreSaveRender::Render)
    }

    /// Every annotation in the document, in page and `/Annots` order.
    pub fn annotations(&self) -> Result<Vec<AnnotationInfo>, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        collect_annotations(self.inner(), self.hooks().as_ref())
    }

    fn annotate_with(
        &self,
        ops: &[AnnotationOp],
        pre_save_render: PreSaveRender,
    ) -> Result<(PdfDocument, AnnotateReport), PdfError> {
        if ops.is_empty() {
            return Err(PdfError::invalid("annotate needs at least one annotation"));
        }
        let _pdfium_guard = backend::operation_guard();
        self.ensure_permitted("annotate", PdfWritePermission::Annotate)?;

        // (1) Validate every op and resolve `text` targets before anything
        // is written, so a bad third annotation leaves no half-written file.
        let plans = plan_annotations(self.inner(), ops)?;
        let annotations_before = collect_annotations(self.inner(), self.hooks().as_ref())?.len();

        // Annotations whose rects overlap on one page are written in
        // successive saves, each verified against the previous save, so a
        // pixel change inside a rect belongs to that annotation alone: a
        // sibling's ink cannot make a blank one read as visible.
        let layers = overlap_layers(&plans);
        let mut outcomes = Vec::with_capacity(plans.len());
        let mut current: Option<PdfDocument> = None;
        for layer in &layers {
            let base = current.as_ref().unwrap_or(self);
            let (next, layer_outcomes) = base.annotate_layer(&plans, layer, pre_save_render)?;
            outcomes.extend(layer_outcomes);
            current = Some(next);
        }
        let output = current.expect("at least one layer when ops is non-empty");
        outcomes.sort_by_key(|(position, _)| *position);
        // Each layer already proved its save kept every earlier annotation.
        let annotations_after = collect_annotations(output.inner(), self.hooks().as_ref())?.len();
        let report = AnnotateReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            annotations: outcomes.into_iter().map(|(_, outcome)| outcome).collect(),
            annotations_before,
            annotations_after,
            note: "Annotations are /Annots entries on retained pages; no page content stream was \
                   regenerated. Each touched page was rendered once before saving so pdfium wrote \
                   appearance streams (/AP) into the annotation dictionaries — including for any \
                   pre-existing annotation on those pages that lacked one — and pdfium's private \
                   marker /PDFIUM_HasGeneratedAP is saved beside each generated /AP (its C API \
                   has no key remover). has_appearance and visible_in_render are measured on the \
                   saved bytes; annotations whose rects overlap on one page were written in \
                   successive saves so each pixel diff is attributable to one annotation (their \
                   /Annots order then follows the saves, not the request). A viewer that ignores \
                   /AP for sticky notes draws its own icon instead. free_text is a Stamp carrying \
                   a real text object, not an editable /FreeText: its text is not in the \
                   selectable text layer, and text_fits says whether it sat inside rect. Links \
                   have no appearance and are verified by reading the link back; internal page \
                   targets cannot be written. Saving is a full rewrite (FPDF_SaveAsCopy): \
                   existing annotations are preserved semantically, never byte-for-byte.",
        };
        Ok((output, report))
    }

    /// Write one layer of non-overlapping annotations and verify each against
    /// `self`, returning the saved document and the outcomes keyed by their
    /// position in the request.
    fn annotate_layer(
        &self,
        plans: &[PlannedAnnotation<'_>],
        layer: &[usize],
        pre_save_render: PreSaveRender,
    ) -> Result<(PdfDocument, Vec<(usize, AnnotationOutcome)>), PdfError> {
        let selected = layer
            .iter()
            .map(|&position| &plans[position])
            .collect::<Vec<_>>();
        let annotations_before = collect_annotations(self.inner(), self.hooks().as_ref())?.len();

        // (2) Baseline crops in RGB — a highlight is a colour change, not a
        // darkening — taken from the scratch parse before anything is
        // created on it: the same bytes as `self`, and the render's side
        // effect (pdfium filling in-memory /AP entries) lands on the scratch,
        // so `self` is never mutated, not even in memory.
        let mut scratch = self.scratch()?;
        let baselines = crop_rects(
            &scratch,
            &selected
                .iter()
                .map(|plan| match plan.op {
                    AnnotationOp::Link(_) => None,
                    _ => Some((plan.index, plan.rect)),
                })
                .collect::<Vec<_>>(),
            self.hooks().as_ref(),
        )?;

        // (3) Create on the scratch parse.
        let created = create_annotations(&mut scratch, &selected, self.hooks().as_ref())?;

        // (5) Render each touched page once so pdfium's generator writes the
        // appearance streams the save then persists.
        if pre_save_render == PreSaveRender::Render {
            let mut touched = selected.iter().map(|plan| plan.index).collect::<Vec<_>>();
            touched.sort_unstable();
            touched.dedup();
            for index in touched {
                crate::hooks::check_cancelled(self.hooks().as_ref())?;
                let page = scratch.pages().get(index).map_err(|error| {
                    PdfError::backend(format!("Could not open page {}: {error}", index + 1))
                })?;
                super::pdfium::check_render_budget(
                    index as usize + 1,
                    page.width().value,
                    page.height().value,
                    VERIFY_RENDER_WIDTH_PX as u32,
                    VERIFY_RENDER_REMEDY,
                )?;
                page.render_with_config(
                    &PdfRenderConfig::new().set_target_width(VERIFY_RENDER_WIDTH_PX),
                )
                .map_err(|error| {
                    PdfError::backend(format!("Could not render page {}: {error}", index + 1))
                })?;
            }
        }

        // (6) Save, reopen, and verify on the saved bytes. The annotation
        // list is read before any render of the output, so `has_appearance`
        // is what the bytes carry.
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        drop(scratch);
        let after = collect_annotations(output.inner(), self.hooks().as_ref())?;
        let annotations_after = after.len();
        if annotations_after != annotations_before + created.len() {
            return Err(PdfError::backend(format!(
                "the saved file has {annotations_after} annotations but the source had \
                 {annotations_before} and {} were added; existing annotations did not survive \
                 the save",
                created.len()
            )));
        }
        let mut infos = Vec::with_capacity(created.len());
        for created in &created {
            let Some(info) = after
                .iter()
                .find(|info| info.id.as_deref() == Some(created.id.as_str()))
            else {
                return Err(PdfError::backend(format!(
                    "annotation {} was written but is not in the saved file",
                    created.id
                )));
            };
            infos.push(info);
        }
        let nows = crop_rects(
            output.inner(),
            &selected
                .iter()
                .zip(&infos)
                .map(|(plan, info)| match plan.op {
                    AnnotationOp::Link(_) => None,
                    _ => Some((plan.index, info.rect)),
                })
                .collect::<Vec<_>>(),
            self.hooks().as_ref(),
        )?;
        let mut outcomes = Vec::with_capacity(created.len());
        for ((((&position, plan), created), info), (baseline, now)) in layer
            .iter()
            .zip(&selected)
            .zip(&created)
            .zip(&infos)
            .zip(baselines.iter().zip(&nows))
        {
            let (visible_in_render, link_read_back) = match plan.op {
                AnnotationOp::Link(link) => link_visibility(output.inner(), plan, link)?,
                _ => {
                    let visibility = if baseline.is_empty() || baseline.len() != now.len() {
                        AnnotationVisibility::Unverified {
                            reason: format!(
                                "the saved rect {:?} does not crop to the same pixels as the \
                                 requested rect {:?}",
                                info.rect, plan.rect
                            ),
                        }
                    } else if color_changed(baseline, now) {
                        AnnotationVisibility::Visible
                    } else {
                        AnnotationVisibility::NotVisible
                    };
                    (visibility, None)
                }
            };
            outcomes.push((
                position,
                AnnotationOutcome {
                    id: created.id.clone(),
                    kind: plan.op.kind(),
                    subtype: info.subtype.clone(),
                    page: plan.page,
                    index: info.index,
                    rect: info.rect,
                    quads: info.quads.clone(),
                    contents_read_back: info.contents.clone(),
                    author_read_back: info.author.clone(),
                    has_appearance: info.has_appearance,
                    visible_in_render,
                    text_fits: created.text_fits,
                    link_read_back,
                },
            ));
        }
        Ok((output, outcomes))
    }
}

impl PdfDocument {
    /// `annotate`'s checks on `output`, a document that claims to be this
    /// one with `report`'s annotations added. `unmatched` is `output`'s
    /// annotation list read before anything rendered it, so its
    /// `has_appearance` is what the bytes carry, less the annotations an
    /// earlier step already matched. Each outcome is matched in that list by
    /// page, subtype, rect and quads (to 0.5 pt), contents and author — never
    /// by `/NM`, which each run mints afresh — and taken out of it, so two
    /// identical annotations need two in the output. Then it is re-checked
    /// there: its appearance's presence (not what the appearance draws), and
    /// its rect's colour against this document's render (a link, its
    /// read-back instead). `None` for an outcome with no match. Annotations
    /// of one step that overlap share their pixels here; the layered saves
    /// attribute them only in `annotate` itself.
    pub(crate) fn recheck_annotations(
        &self,
        report: &AnnotateReport,
        output: &PdfDocument,
        unmatched: &mut Vec<AnnotationInfo>,
    ) -> Result<Vec<Option<AnnotationOutcome>>, PdfError> {
        use crate::preservation::half_points;
        let _pdfium_guard = backend::operation_guard();
        let key = |page: u32,
                   subtype: &str,
                   rect: [f32; 4],
                   quads: &[[f32; 8]],
                   contents: &Option<String>,
                   author: &Option<String>| {
            (
                page,
                subtype.to_string(),
                rect.map(half_points),
                quads
                    .iter()
                    .map(|quad| quad.map(half_points))
                    .collect::<Vec<_>>(),
                contents.clone(),
                author.clone(),
            )
        };
        let matches: Vec<Option<AnnotationInfo>> = report
            .annotations
            .iter()
            .map(|outcome| {
                let wanted = key(
                    outcome.page,
                    &outcome.subtype,
                    outcome.rect,
                    &outcome.quads,
                    &outcome.contents_read_back,
                    &outcome.author_read_back,
                );
                let position = unmatched.iter().position(|info| {
                    key(
                        info.page,
                        &info.subtype,
                        info.rect,
                        &info.quads,
                        &info.contents,
                        &info.author,
                    ) == wanted
                })?;
                Some(unmatched.remove(position))
            })
            .collect();
        let drawn = |outcome: &AnnotationOutcome, info: Option<&AnnotationInfo>| {
            info.filter(|_| outcome.kind != AnnotationKind::Link)
                .map(|info| (outcome.page as PdfPageIndex - 1, info.rect))
        };
        let hooks = self.hooks().as_ref();
        let before = crop_rects(
            self.inner(),
            &report
                .annotations
                .iter()
                .zip(&matches)
                .map(|(outcome, info)| {
                    drawn(outcome, info.as_ref()).map(|(index, _)| (index, outcome.rect))
                })
                .collect::<Vec<_>>(),
            hooks,
        )?;
        let now = crop_rects(
            output.inner(),
            &report
                .annotations
                .iter()
                .zip(&matches)
                .map(|(outcome, info)| drawn(outcome, info.as_ref()))
                .collect::<Vec<_>>(),
            hooks,
        )?;
        let mut rechecked = Vec::with_capacity(report.annotations.len());
        for (((outcome, info), before), now) in report
            .annotations
            .iter()
            .zip(&matches)
            .zip(&before)
            .zip(&now)
        {
            let Some(info) = info else {
                rechecked.push(None);
                continue;
            };
            let (visible_in_render, link_read_back) = if outcome.kind == AnnotationKind::Link {
                let links = super::pdfium::page_links(&super::pdfium::page_at(
                    output.inner(),
                    outcome.page as usize,
                )?);
                let found = links.into_iter().find(|link| {
                    link.bbox.map(half_points) == info.rect.map(half_points)
                        && Some(&link.target) == outcome.link_read_back.as_ref()
                });
                match found {
                    Some(link) => (
                        AnnotationVisibility::NotApplicable {
                            reason: "links have no appearance; verified by link read-back"
                                .to_string(),
                        },
                        Some(link.target),
                    ),
                    None => (AnnotationVisibility::NotVisible, None),
                }
            } else if before.is_empty() || before.len() != now.len() {
                (
                    AnnotationVisibility::Unverified {
                        reason: format!(
                            "the output's rect {:?} does not crop to the same pixels as the \
                             replay's rect {:?}",
                            info.rect, outcome.rect
                        ),
                    },
                    None,
                )
            } else if color_changed(before, now) {
                (AnnotationVisibility::Visible, None)
            } else {
                (AnnotationVisibility::NotVisible, None)
            };
            rechecked.push(Some(AnnotationOutcome {
                id: info.id.clone().unwrap_or_default(),
                index: info.index,
                rect: info.rect,
                has_appearance: info.has_appearance,
                visible_in_render,
                link_read_back,
                ..outcome.clone()
            }));
        }
        Ok(rechecked)
    }
}

/// Split the plans into layers of annotations whose rects do not overlap on
/// the same page, in request order: each plan joins the first layer none of
/// whose members overlap it. Links draw nothing and are verified by
/// read-back, so they neither block nor are blocked.
fn overlap_layers(plans: &[PlannedAnnotation<'_>]) -> Vec<Vec<usize>> {
    let mut layers: Vec<Vec<usize>> = Vec::new();
    for (position, plan) in plans.iter().enumerate() {
        let draws = !matches!(plan.op, AnnotationOp::Link(_));
        let clear = |layer: &Vec<usize>| {
            !draws
                || layer.iter().all(|&other| {
                    let other = &plans[other];
                    matches!(other.op, AnnotationOp::Link(_))
                        || other.index != plan.index
                        || !rects_overlap(other.rect, plan.rect)
                })
        };
        match layers.iter_mut().find(|layer| clear(layer)) {
            Some(layer) => layer.push(position),
            None => layers.push(vec![position]),
        }
    }
    layers
}

pub(in super::super) fn collect_annotations(
    document: &PdfiumDocument<'_>,
    hooks: &dyn PdfHooks,
) -> Result<Vec<AnnotationInfo>, PdfError> {
    let mut all = Vec::new();
    for (index, page) in pdfium::each_page(document, hooks).enumerate() {
        all.extend(pdfium::collect_annotations_on_page(&page?, index + 1));
    }
    Ok(all)
}

fn plan_annotations<'op>(
    source: &PdfiumDocument<'_>,
    ops: &'op [AnnotationOp],
) -> Result<Vec<PlannedAnnotation<'op>>, PdfError> {
    let page_count = source.pages().len();
    let mut plans = Vec::with_capacity(ops.len());
    for op in ops {
        let page = op.page();
        let index = page_index(page, page_count)?;
        let (rect, quads) = match op {
            AnnotationOp::StickyNote(note) => {
                if note.contents.trim().is_empty() {
                    return Err(PdfError::invalid(format!(
                        "sticky_note on page {page} needs non-empty contents"
                    )));
                }
                let [x, y] = note.at;
                if !x.is_finite() || !y.is_finite() {
                    return Err(PdfError::invalid(format!(
                        "sticky_note on page {page} has a non-finite 'at'"
                    )));
                }
                ([x, y, x + NOTE_ICON_SIZE, y + NOTE_ICON_SIZE], Vec::new())
            }
            AnnotationOp::FreeText(text) => {
                if text.contents.trim().is_empty() {
                    return Err(PdfError::invalid(format!(
                        "free_text on page {page} needs non-empty contents"
                    )));
                }
                if !text.size.is_finite() || text.size <= 0.0 {
                    return Err(PdfError::invalid(format!(
                        "free_text on page {page} needs a positive size; got {}",
                        text.size
                    )));
                }
                // The stamp draws `contents` with the same embedded face.
                let what = format!("free_text on page {page}");
                refuse_long_drawn_text(&what, &text.contents)?;
                refuse_missing_glyphs(&what, &text.contents)?;
                (checked_rect("free_text", page, text.rect)?, Vec::new())
            }
            AnnotationOp::Highlight(markup)
            | AnnotationOp::Underline(markup)
            | AnnotationOp::Strikeout(markup) => {
                let kind = match op {
                    AnnotationOp::Highlight(_) => "highlight",
                    AnnotationOp::Underline(_) => "underline",
                    _ => "strikeout",
                };
                checked_opacity(kind, page, markup.opacity)?;
                let boxes = match (&markup.text, &markup.rects) {
                    (Some(_), Some(_)) => {
                        return Err(PdfError::invalid(format!(
                            "{kind} on page {page}: give either text or rects, not both"
                        )))
                    }
                    (None, None) => {
                        return Err(PdfError::invalid(format!(
                            "{kind} on page {page}: give text to find on the page, or rects"
                        )))
                    }
                    (None, Some(rects)) => {
                        if rects.is_empty() {
                            return Err(PdfError::invalid(format!(
                                "{kind} on page {page}: rects must not be empty"
                            )));
                        }
                        rects
                            .iter()
                            .map(|rect| checked_rect(kind, page, *rect))
                            .collect::<Result<Vec<_>, _>>()?
                    }
                    (Some(text), None) => {
                        find_text_on_page(source, index, page, text, markup.occurrence, kind)?
                    }
                };
                for rect in &boxes {
                    require_annotation_on_page(source, page, *rect)?;
                }
                let quads = boxes.iter().map(|rect| acrobat_quad(*rect)).collect();
                (union_rect(&boxes), quads)
            }
            AnnotationOp::Square(square) => {
                checked_opacity("square", page, square.opacity)?;
                if square.stroke_width != 1.0 {
                    return Err(PdfError::unsupported(format!(
                        "square on page {page}: stroke_width {} cannot be written — pdfium's \
                         C API has no border setter, so squares are always 1pt; use overlay's \
                         rect for a different width",
                        square.stroke_width
                    )));
                }
                (checked_rect("square", page, square.rect)?, Vec::new())
            }
            AnnotationOp::Link(link) => {
                if link.page_target.is_some() {
                    return Err(PdfError::unsupported(format!(
                        "link on page {page}: internal page links cannot be written — pdfium's \
                         C API offers FPDFAnnot_SetURI only and no destination (GoTo) setter; \
                         give a url instead"
                    )));
                }
                let url = link
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .ok_or_else(|| PdfError::invalid(format!("link on page {page} needs a url")))?;
                let lower = url.to_ascii_lowercase();
                if !(lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("mailto:"))
                {
                    return Err(PdfError::invalid(format!(
                        "link on page {page}: url must start with http://, https:// or mailto:; \
                         got {url:?}"
                    )));
                }
                (checked_rect("link", page, link.rect)?, Vec::new())
            }
        };
        require_annotation_on_page(source, page, rect)?;
        plans.push(PlannedAnnotation {
            op,
            page,
            index,
            rect,
            quads,
        });
    }
    Ok(plans)
}

/// Validate only annotations being created. Existing
/// off-page annotations in imported files remain opaque and are preserved.
fn require_annotation_on_page(
    source: &PdfiumDocument<'_>,
    page_number: u32,
    rect: [f32; 4],
) -> Result<(), PdfError> {
    checked_rect("annotation", page_number, rect)?;
    let page = pdfium::page_at(source, page_number as usize)?;
    // FPDF_GetPageBoundingBox returns MediaBox intersected with CropBox,
    // including inherited boxes. Unlike width/height, these retain the
    // PDF user-space origin and do not swap coordinates on rotated pages.
    let bounds = page.boundaries().bounding().map_err(|error| {
        PdfError::backend(format!(
            "Could not read page {page_number}'s visible bounds: {error}"
        ))
    })?;
    let bounds = bounds.bounds;
    let visible = [
        bounds.left().value,
        bounds.bottom().value,
        bounds.right().value,
        bounds.top().value,
    ];
    // Partial overlap is allowed. Merely touching an edge has no visible area.
    if rect[0].max(visible[0]) >= rect[2].min(visible[2])
        || rect[1].max(visible[1]) >= rect[3].min(visible[3])
    {
        return Err(PdfError::invalid(format!(
            "annotation rect {rect:?} is outside page {page_number}'s visible bounds \
             {visible:?} (CropBox intersected with MediaBox). Choose a rectangle that \
             overlaps those bounds in PDF points [left, bottom, right, top]; coordinates \
             use the bottom-left origin. Nothing was written."
        )));
    }
    Ok(())
}

fn checked_rect(kind: &str, page: u32, rect: [f32; 4]) -> Result<[f32; 4], PdfError> {
    let [left, bottom, right, top] = rect;
    if !rect.iter().all(|value| value.is_finite()) || right <= left || top <= bottom {
        return Err(PdfError::invalid(format!(
            "{kind} rect on page {page} must be [left, bottom, right, top] with right > left \
             and top > bottom; got {rect:?}"
        )));
    }
    Ok(rect)
}

fn checked_opacity(kind: &str, page: u32, opacity: f32) -> Result<(), PdfError> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err(PdfError::invalid(format!(
            "{kind} on page {page}: opacity must be between 0 and 1; got {opacity}"
        )));
    }
    Ok(())
}

/// Resolve `text` to the boxes of one occurrence on one page. Zero hits, or
/// several without `occurrence`, fail listing what was found, so the caller
/// can pick rather than guess.
fn find_text_on_page(
    source: &PdfiumDocument<'_>,
    index: PdfPageIndex,
    page: u32,
    text: &str,
    occurrence: Option<usize>,
    kind: &str,
) -> Result<Vec<[f32; 4]>, PdfError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(PdfError::invalid(format!(
            "{kind} on page {page}: text must not be empty"
        )));
    }
    let pdf_page = source
        .pages()
        .get(index)
        .map_err(|error| PdfError::backend(format!("Could not open page {page}: {error}")))?;
    let hits = super::pdfium::page_search_hits(&pdf_page, text)?;
    let describe = |hits: &[Vec<[f32; 4]>]| {
        hits.iter()
            .enumerate()
            .map(|(number, boxes)| format!("{}: {:?}", number + 1, union_rect(boxes)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    match (hits.len(), occurrence) {
        (0, _) => Err(PdfError::invalid(format!(
            "{kind} on page {page}: text {text:?} was not found on that page (nothing found)"
        ))),
        (1, None) => Ok(hits.into_iter().next().unwrap_or_default()),
        (count, None) => Err(PdfError::invalid(format!(
            "{kind} on page {page}: text {text:?} occurs {count} times on that page; pass \
             occurrence (1-based) to choose one: {}",
            describe(&hits)
        ))),
        (count, Some(wanted)) if (1..=count).contains(&wanted) => {
            Ok(hits.into_iter().nth(wanted - 1).unwrap_or_default())
        }
        (count, Some(wanted)) => Err(PdfError::invalid(format!(
            "{kind} on page {page}: occurrence {wanted} is out of range; text {text:?} occurs \
             {count} time(s) on that page: {}",
            describe(&hits)
        ))),
    }
}

/// QuadPoints in the order the specification and Acrobat read: upper-left,
/// upper-right, lower-left, lower-right. The crate's `PdfQuadPoints::from_rect`
/// emits counter-clockwise from the bottom-left instead, which pdfium's
/// generator draws as a near-zero-width sliver: 13 px changed against 398
/// for this order over the same rect (measured in the highlight test below).
fn acrobat_quad(rect: [f32; 4]) -> [f32; 8] {
    let [left, bottom, right, top] = rect;
    [left, top, right, top, left, bottom, right, bottom]
}

fn union_rect(rects: &[[f32; 4]]) -> [f32; 4] {
    let mut iter = rects.iter().copied();
    let Some(first) = iter.next() else {
        return [0.0; 4];
    };
    iter.fold(first, |union, rect| {
        [
            union[0].min(rect[0]),
            union[1].min(rect[1]),
            union[2].max(rect[2]),
            union[3].max(rect[3]),
        ]
    })
}

fn pdf_rect(rect: [f32; 4]) -> PdfRect {
    let [left, bottom, right, top] = rect;
    // Argument order is (bottom, left, top, right).
    PdfRect::new_from_values(bottom, left, top, right)
}

fn pdf_color(rgb: [u8; 3], opacity: f32) -> PdfColor {
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    PdfColor::new(rgb[0], rgb[1], rgb[2], alpha)
}

/// The only place annotation colours are set. `FPDFAnnot_SetColor` writes
/// `/C`, `/IC` and `/CA` and refuses once an appearance stream exists — at
/// which point the crate falls into an `FPDF_PAGEOBJECT` pun over the
/// annotation handle — so this must run before any render or object
/// append, and a source lock (`annotation_colors_are_only_set_here`) keeps
/// every colour setter inside this function.
fn style_annotation<T: PdfPageAnnotationCommon>(
    annotation: &mut T,
    stroke: Option<PdfColor>,
    fill: Option<PdfColor>,
    what: &str,
) -> Result<(), PdfError> {
    if let Some(stroke) = stroke {
        annotation
            .set_stroke_color(stroke)
            .map_err(|error| PdfError::backend(format!("Could not colour {what}: {error}")))?;
    }
    if let Some(fill) = fill {
        annotation
            .set_fill_color(fill)
            .map_err(|error| PdfError::backend(format!("Could not fill {what}: {error}")))?;
    }
    Ok(())
}

/// Metadata every created annotation carries: contents, author, the Print
/// flag (a fresh `/F` is 0, so without this the note would not print), the
/// `/NM` id, and the host clock's `/CreationDate` and `/M`. The dates go
/// last: every other setter in pdfium-render stamps `/M` with the system
/// clock, and setting `/M` itself does not, so nothing after this call may
/// set a string value on the annotation.
fn label_annotation<T: PdfPageAnnotationCommon>(
    annotation: &mut T,
    contents: Option<&str>,
    author: &str,
    id: &str,
    now: chrono::DateTime<chrono::Utc>,
    what: &str,
) -> Result<(), PdfError> {
    if let Some(contents) = contents {
        annotation.set_contents(contents).map_err(|error| {
            PdfError::backend(format!("Could not set contents of {what}: {error}"))
        })?;
    }
    annotation.set_creator(author).map_err(|error| {
        PdfError::backend(format!("Could not set the author of {what}: {error}"))
    })?;
    annotation.set_is_printed(true).map_err(|error| {
        PdfError::backend(format!("Could not set the Print flag of {what}: {error}"))
    })?;
    annotation
        .set_name(id)
        .map_err(|error| PdfError::backend(format!("Could not name {what}: {error}")))?;
    annotation
        .set_creation_date(now)
        .and_then(|()| annotation.set_modification_date(now))
        .map_err(|error| PdfError::backend(format!("Could not date {what}: {error}")))?;
    Ok(())
}

/// Create `plans` on `scratch`. Every typed annotation handle is closed at
/// the end of its arm: the crate closes handles only for its enum type, and
/// a leaked stamp context keeps the embedded font alive (measured 316–376 KB
/// per free_text call before this; near zero after).
fn create_annotations(
    scratch: &mut PdfiumDocument<'static>,
    plans: &[&PlannedAnnotation<'_>],
    hooks: &dyn PdfHooks,
) -> Result<Vec<CreatedAnnotation>, PdfError> {
    let now = chrono::DateTime::<chrono::Utc>::from(hooks.now());
    let needs_font = plans
        .iter()
        .any(|plan| matches!(plan.op, AnnotationOp::FreeText(_)));
    let font = if needs_font {
        Some(
            scratch
                .fonts_mut()
                .load_true_type_from_bytes(OVERLAY_FONT, true)
                .map_err(|error| {
                    PdfError::backend(format!("Could not embed the annotation font: {error}"))
                })?,
        )
    } else {
        None
    };
    let mut created = Vec::with_capacity(plans.len());
    for plan in plans {
        let mut page = scratch.pages().get(plan.index).map_err(|error| {
            PdfError::backend(format!("Could not open page {}: {error}", plan.page))
        })?;
        // An /Annots-only edit must never rewrite the page's content
        // stream; the crate would otherwise regenerate it on every change.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
        let id = format!("{ANNOTATION_ID_PREFIX}{}", hooks.new_annotation_id());
        let what = format!("{:?} on page {}", plan.op.kind(), plan.page);
        let bounds = pdf_rect(plan.rect);
        let mut text_fits = None;
        match plan.op {
            AnnotationOp::StickyNote(note) => {
                let mut annotation = page
                    .annotations_mut()
                    .create_text_annotation(&note.contents)
                    .map_err(|error| {
                        PdfError::backend(format!("Could not create {what}: {error}"))
                    })?;
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                style_annotation(
                    &mut annotation,
                    Some(pdf_color(note.color, 1.0)),
                    None,
                    &what,
                )?;
                label_annotation(&mut annotation, None, &note.author, &id, now, &what)?;
                annotation.close();
            }
            AnnotationOp::FreeText(text) => {
                let font = font.expect("loaded when a free_text op is planned");
                let mut annotation =
                    page.annotations_mut()
                        .create_stamp_annotation()
                        .map_err(|error| {
                            PdfError::backend(format!("Could not create {what}: {error}"))
                        })?;
                // Bounds first: the appearance pdfium builds at the first
                // append takes its BBox from /Rect.
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                label_annotation(
                    &mut annotation,
                    Some(&text.contents),
                    &text.author,
                    &id,
                    now,
                    &what,
                )?;
                let [left, _, _, top] = plan.rect;
                let mut object = PdfPageTextObject::new(
                    scratch,
                    &text.contents,
                    font,
                    PdfPoints::new(text.size),
                )
                .map_err(|error| PdfError::backend(format!("Could not typeset {what}: {error}")))?;
                object
                    .set_fill_color(pdf_color(text.color, 1.0))
                    .map_err(|error| {
                        PdfError::backend(format!("Could not colour {what}: {error}"))
                    })?;
                // Baseline a cap-height plus a hair below the top edge.
                object
                    .translate(
                        PdfPoints::new(left + 2.0),
                        PdfPoints::new(top - 2.0 - text.size * 0.8),
                    )
                    .map_err(|error| {
                        PdfError::backend(format!("Could not position {what}: {error}"))
                    })?;
                let placed = annotation
                    .objects_mut()
                    .add_text_object(object)
                    .map_err(|error| {
                        PdfError::backend(format!("Could not append text to {what}: {error}"))
                    })?;
                let glyphs = placed
                    .bounds()
                    .map_err(|error| {
                        PdfError::backend(format!("Could not measure {what}: {error}"))
                    })?
                    .to_rect();
                let [left, bottom, right, top] = plan.rect;
                const TOLERANCE: f32 = 0.5;
                text_fits = Some(
                    glyphs.left().value >= left - TOLERANCE
                        && glyphs.right().value <= right + TOLERANCE
                        && glyphs.bottom().value >= bottom - TOLERANCE
                        && glyphs.top().value <= top + TOLERANCE,
                );
                drop(placed);
                annotation.close();
            }
            AnnotationOp::Highlight(markup) => {
                let mut annotation = page
                    .annotations_mut()
                    .create_highlight_annotation()
                    .map_err(|error| {
                        PdfError::backend(format!("Could not create {what}: {error}"))
                    })?;
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                append_quads(annotation.attachment_points_mut(), &plan.quads, &what)?;
                let color = markup.color.unwrap_or([255, 235, 60]);
                style_annotation(
                    &mut annotation,
                    Some(pdf_color(color, markup.opacity)),
                    None,
                    &what,
                )?;
                label_annotation(
                    &mut annotation,
                    markup.contents.as_deref(),
                    &markup.author,
                    &id,
                    now,
                    &what,
                )?;
                annotation.close();
            }
            AnnotationOp::Underline(markup) => {
                let mut annotation = page
                    .annotations_mut()
                    .create_underline_annotation()
                    .map_err(|error| {
                        PdfError::backend(format!("Could not create {what}: {error}"))
                    })?;
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                append_quads(annotation.attachment_points_mut(), &plan.quads, &what)?;
                let color = markup.color.unwrap_or([220, 0, 0]);
                style_annotation(
                    &mut annotation,
                    Some(pdf_color(color, markup.opacity)),
                    None,
                    &what,
                )?;
                label_annotation(
                    &mut annotation,
                    markup.contents.as_deref(),
                    &markup.author,
                    &id,
                    now,
                    &what,
                )?;
                annotation.close();
            }
            AnnotationOp::Strikeout(markup) => {
                let mut annotation = page
                    .annotations_mut()
                    .create_strikeout_annotation()
                    .map_err(|error| {
                        PdfError::backend(format!("Could not create {what}: {error}"))
                    })?;
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                append_quads(annotation.attachment_points_mut(), &plan.quads, &what)?;
                let color = markup.color.unwrap_or([220, 0, 0]);
                style_annotation(
                    &mut annotation,
                    Some(pdf_color(color, markup.opacity)),
                    None,
                    &what,
                )?;
                label_annotation(
                    &mut annotation,
                    markup.contents.as_deref(),
                    &markup.author,
                    &id,
                    now,
                    &what,
                )?;
                annotation.close();
            }
            AnnotationOp::Square(square) => {
                let mut annotation =
                    page.annotations_mut()
                        .create_square_annotation()
                        .map_err(|error| {
                            PdfError::backend(format!("Could not create {what}: {error}"))
                        })?;
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                let color = pdf_color(square.color, square.opacity);
                style_annotation(
                    &mut annotation,
                    Some(color),
                    square.fill.then_some(color),
                    &what,
                )?;
                label_annotation(
                    &mut annotation,
                    square.contents.as_deref(),
                    &square.author,
                    &id,
                    now,
                    &what,
                )?;
                annotation.close();
            }
            AnnotationOp::Link(link) => {
                let url = link.url.as_deref().unwrap_or_default().trim();
                let mut annotation =
                    page.annotations_mut()
                        .create_link_annotation(url)
                        .map_err(|error| {
                            PdfError::backend(format!("Could not create {what}: {error}"))
                        })?;
                annotation.set_bounds(bounds).map_err(|error| {
                    PdfError::backend(format!("Could not place {what}: {error}"))
                })?;
                annotation.set_name(&id).map_err(|error| {
                    PdfError::backend(format!("Could not name {what}: {error}"))
                })?;
                annotation.close();
            }
        }
        created.push(CreatedAnnotation { id, text_fits });
    }
    Ok(created)
}

fn append_quads(
    points: &mut PdfPageAnnotationAttachmentPoints<'_>,
    quads: &[[f32; 8]],
    what: &str,
) -> Result<(), PdfError> {
    for [x1, y1, x2, y2, x3, y3, x4, y4] in quads.iter().copied() {
        points
            .create_attachment_point_at_end(PdfQuadPoints::new_from_values(
                x1, y1, x2, y2, x3, y3, x4, y4,
            ))
            .map_err(|error| {
                PdfError::backend(format!("Could not attach {what} to its text: {error}"))
            })?;
    }
    Ok(())
}

/// Links draw nothing, so "visible" is the wrong question; the saved page's
/// link list must carry the rect with the URL instead.
fn link_visibility(
    output: &PdfiumDocument<'_>,
    plan: &PlannedAnnotation<'_>,
    link: &LinkOp,
) -> Result<(AnnotationVisibility, Option<super::PdfLinkTarget>), PdfError> {
    const TOLERANCE: f32 = 0.5;
    let url = link.url.as_deref().unwrap_or_default().trim();
    let content = super::pdfium::page_content_of(output, plan.page as usize)?;
    let found = content.links.into_iter().find(|candidate| {
        candidate
            .bbox
            .iter()
            .zip(plan.rect.iter())
            .all(|(a, b)| (a - b).abs() <= TOLERANCE)
            && matches!(&candidate.target, super::PdfLinkTarget::ExternalUrl { uri } if uri == url)
    });
    Ok(match found {
        Some(link) => (
            AnnotationVisibility::NotApplicable {
                reason: "links have no appearance; verified by link read-back".to_string(),
            },
            Some(link.target),
        ),
        None => (AnnotationVisibility::NotVisible, None),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{assemble_pdf, flat_fixture, pdfium_or_skip, stream, stream_with};
    use super::*;
    use crate::{PdfOperation, PdfOperationOutcome, PdfTransaction};
    // File shims over the core; a host's own adapter is tested in the host.
    use crate::test_support::files::{annotate, annotations};
    use std::path::{Path, PathBuf};

    // -----------------------------------------------------------------------
    // Annotations
    // -----------------------------------------------------------------------

    /// A hand-built one-page PDF with pre-existing annotations of every kind
    /// the read-back must classify: a /Text without /AP (contents, /T), a
    /// /Highlight with Acrobat-order QuadPoints and an /AP, a /Square, a
    /// /Link /URI, a /FreeText with /DA, and one Widget. The page prints
    /// "net revenue" twice so text targeting has an ambiguous case.
    pub(in super::super) fn annotated_fixture(dir: &Path) -> PathBuf {
        let highlight_ap = "/GS gs 1 1 0 rg 72 695 128 20 re f";
        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 12 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Annots [6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R] \
             /Contents 4 0 R /Resources << /Font << /Helv 5 0 R >> >> >>"
                .to_string(),
            stream(
                "BT /Helv 12 Tf 72 700 Td (Annotated fixture: net revenue rose) Tj \
                 0 -30 Td (Second line net revenue again) Tj ET",
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Annot /Subtype /Text /Rect [500 700 520 720] /Contents (Fixture note) \
             /T (Fixture Author) /F 4 >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Highlight /Rect [72 695 200 715] \
             /QuadPoints [72 715 200 715 72 695 200 695] /C [1 1 0] /F 4 \
             /AP << /N 13 0 R >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Square /Rect [300 600 400 650] /C [1 0 0] /F 4 >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Link /Rect [72 640 200 660] \
             /A << /S /URI /URI (https://example.com/fixture) >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /FreeText /Rect [72 500 300 540] \
             /Contents (Free text fixture) /DA (/Helv 12 Tf 0 g) /F 4 >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [150 400 400 425] /F 4 \
             /DA (/Helv 10 Tf 0 g) /P 3 0 R >>"
                .to_string(),
            "<< /Fields [11 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >>"
                .to_string(),
            stream_with(
                "<< /Type /XObject /Subtype /Form /BBox [72 695 200 715] \
                 /Resources << /ExtGState << /GS << /BM /Multiply >> >> >>",
                highlight_ap,
            ),
        ];
        let path = dir.join("annotated.pdf");
        std::fs::write(&path, assemble_pdf(&objects)).unwrap();
        path
    }

    fn annotated_document(dir: &Path) -> Option<PdfDocument> {
        let bytes = std::fs::read(annotated_fixture(dir)).unwrap();
        pdfium_or_skip(PdfDocument::open(bytes), "open")
    }

    fn note(page: u32, at: [f32; 2], contents: &str) -> AnnotationOp {
        AnnotationOp::StickyNote(StickyNoteOp {
            page,
            at,
            contents: contents.to_string(),
            author: "Tester".to_string(),
            color: default_note_color(),
        })
    }

    fn markup(text: &str) -> TextMarkupOp {
        TextMarkupOp {
            page: 1,
            text: Some(text.to_string()),
            occurrence: None,
            rects: None,
            color: None,
            opacity: 1.0,
            contents: None,
            author: "Tester".to_string(),
        }
    }

    fn square(rect: [f32; 4], fill: bool, opacity: f32) -> AnnotationOp {
        AnnotationOp::Square(SquareOp {
            page: 1,
            rect,
            color: [0, 90, 220],
            fill,
            stroke_width: 1.0,
            opacity,
            contents: Some("boxed".to_string()),
            author: "Tester".to_string(),
        })
    }

    pub(in super::super) fn free_text(rect: [f32; 4], contents: &str) -> AnnotationOp {
        AnnotationOp::FreeText(FreeTextOp {
            page: 1,
            rect,
            contents: contents.to_string(),
            size: 10.0,
            author: "Tester".to_string(),
            color: [0, 0, 0],
        })
    }

    fn link(rect: [f32; 4], url: &str) -> AnnotationOp {
        AnnotationOp::Link(LinkOp {
            page: 1,
            rect,
            url: Some(url.to_string()),
            page_target: None,
        })
    }

    fn small_pages_with_off_page_note() -> Vec<u8> {
        assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [5 0 R] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] >>".to_string(),
            "<< /Type /Annot /Subtype /Text /Rect [72 720 92 740] \
             /Contents (Imported off-page note) /NM (imported-off-page) /F 4 >>"
                .to_string(),
        ])
    }

    #[test]
    fn annotations_outside_visible_page_bounds_are_refused_before_writing() {
        let bytes = small_pages_with_off_page_note();
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes.clone()), "open") else {
            return;
        };
        let before = source.annotations().unwrap();
        for bad in [
            note(1, [72.0, 720.0], "Reviewed by QA"),
            note(1, [300.0, 100.0], "Only touches the edge"),
            link([72.0, 720.0, 92.0, 740.0], "https://example.com"),
        ] {
            let error = source.annotate(&[bad]).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(
                error
                    .message
                    .contains("page 1's visible bounds [0.0, 0.0, 300.0, 400.0]"),
                "{error}"
            );
        }
        // Metadata edits do not introduce or change geometry, so an
        // imported off-page comment can still be updated or removed.
        let (updated, report) = source
            .update_annotations(&[crate::AnnotationUpdate {
                target: crate::AnnotationRef::Id {
                    id: "imported-off-page".to_string(),
                },
                contents: Some("Updated imported comment".to_string()),
                author: None,
            }])
            .unwrap();
        assert!(report.updated[0].updated_as_requested);
        assert_eq!(
            updated.annotations().unwrap()[0].rect,
            [72.0, 720.0, 92.0, 740.0]
        );
        assert_eq!(
            updated.annotations().unwrap()[0].contents.as_deref(),
            Some("Updated imported comment")
        );
        assert_eq!(source.bytes().unwrap().as_ref(), bytes);
        assert_eq!(source.annotations().unwrap(), before);

        let (saved, report) = source
            .annotate(&[note(1, [72.0, 300.0], "Reviewed by QA")])
            .unwrap();
        assert_eq!(
            report.annotations[0].visible_in_render,
            AnnotationVisibility::Visible
        );
        assert!(saved.annotations().unwrap().iter().any(|item| {
            item.id.as_deref() == Some("imported-off-page")
                && item.contents.as_deref() == Some("Imported off-page note")
                && item.rect == [72.0, 720.0, 92.0, 740.0]
        }));
        // Do not impose a new full-containment rule on clipped annotations.
        source
            .annotate(&[link([-10.0, 50.0, 10.0, 70.0], "https://example.com")])
            .unwrap();
    }

    #[test]
    fn annotation_bounds_follow_crop_and_reordered_pages() {
        let Some(source) =
            pdfium_or_skip(PdfDocument::open(small_pages_with_off_page_note()), "open")
        else {
            return;
        };
        let transaction = |edits| PdfTransaction {
            base_revision: Some(source.revision().unwrap().clone()),
            actor: None,
            edits,
        };
        let annotate = |page, at| PdfOperation::Annotate {
            annotations: vec![note(page, at, "Visible comment")],
        };
        let crop = PdfOperation::Crop {
            pages: Some(vec![1]),
            rect: [50.0, 50.0, 200.0, 200.0],
        };
        let error = source
            .apply(&transaction(vec![crop.clone(), annotate(1, [72.0, 300.0])]))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(
            error.message.contains("[50.0, 50.0, 200.0, 200.0]"),
            "{error}"
        );
        let (_, receipt) = source
            .apply(&transaction(vec![crop, annotate(1, [72.0, 100.0])]))
            .unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        let reorder = PdfOperation::ReorderPages { order: vec![2, 1] };
        let (_, receipt) = source
            .apply(&transaction(vec![
                reorder.clone(),
                annotate(1, [72.0, 720.0]),
            ]))
            .unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        let error = source
            .apply(&transaction(vec![reorder, annotate(2, [72.0, 720.0])]))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(
            error
                .message
                .contains("page 2's visible bounds [0.0, 0.0, 300.0, 400.0]"),
            "{error}"
        );
    }

    #[test]
    fn annotation_bounds_use_inherited_crop_media_intersection_with_rotation() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [20 30 320 430] \
             /CropBox [70 80 400 500] /Rotate 90 >>"
                .to_string(),
            "<< /Type /Page /Parent 2 0 R >>".to_string(),
        ]);
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        for at in [[20.0, 30.0], [350.0, 450.0]] {
            let error = source
                .annotate(&[note(1, at, "Outside effective bounds")])
                .unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(
                error.message.contains("[70.0, 80.0, 320.0, 430.0]"),
                "{error}"
            );
        }
        source
            .annotate(&[note(1, [100.0, 100.0], "Inside rotated page")])
            .unwrap();
    }

    #[test]
    fn annotations_enumerates_the_fixture_with_kinds_rects_contents_and_appearance() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let all = document.annotations().unwrap();
        let kinds = all.iter().map(|a| a.kind).collect::<Vec<_>>();
        assert_eq!(
            kinds,
            vec![
                AnnotationKind::StickyNote,
                AnnotationKind::Highlight,
                AnnotationKind::Square,
                AnnotationKind::Link,
                AnnotationKind::FreeText,
                AnnotationKind::Widget,
            ],
            "{all:#?}"
        );
        assert!(all.iter().all(|a| a.id.is_none()), "fixture sets no /NM");
        assert!(all.iter().all(|a| a.page == 1));
        assert_eq!(
            all.iter().map(|a| a.index).collect::<Vec<_>>(),
            (0..6).collect::<Vec<_>>()
        );
        let note = &all[0];
        assert_eq!(note.subtype, "Text");
        assert_eq!(note.contents.as_deref(), Some("Fixture note"));
        assert_eq!(note.author.as_deref(), Some("Fixture Author"));
        assert_eq!(note.rect, [500.0, 700.0, 520.0, 720.0]);
        assert!(note.printed && !note.hidden);
        let highlight = &all[1];
        assert_eq!(
            highlight.quads,
            vec![[72.0, 715.0, 200.0, 715.0, 72.0, 695.0, 200.0, 695.0]]
        );
        assert!(
            all.iter()
                .all(|a| a.has_appearance == (a.kind == AnnotationKind::Highlight)),
            "only the highlight carries an /AP: {:?}",
            all.iter()
                .map(|a| (a.kind, a.has_appearance))
                .collect::<Vec<_>>()
        );
        assert_eq!(all[3].subtype, "Link");
        assert_eq!(all[4].subtype, "FreeText");
        assert_eq!(all[5].subtype, "Widget");
        // The reader's page read carries the same list, via both entry points.
        let via_handle = document.page_content(1).unwrap();
        assert_eq!(via_handle.annotations, all);
        let path = dir.path().join("annotated.pdf");
        let via_path =
            crate::test_support::files::page_content(&path.to_string_lossy(), 1).unwrap();
        assert_eq!(via_path, via_handle);
        assert_eq!(annotations(&path).unwrap(), all);
        assert!(document.capabilities().unwrap().annotations);
    }

    #[test]
    fn annotate_sticky_note_is_visible_in_the_saved_render_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let output = dir.path().join("noted.pdf");
        let before = std::fs::read(&source).unwrap();
        let ops = vec![note(1, [72.0, 600.0], "Check this figure")];
        let Some(written) = pdfium_or_skip(annotate(&source, &output, &ops), "annotate") else {
            return;
        };
        assert_eq!(std::fs::read(&source).unwrap(), before);
        let report = &written.report;
        assert_eq!(report.annotations.len(), 1);
        assert_eq!(report.annotations_before, 0);
        assert_eq!(report.annotations_after, 1);
        let note = &report.annotations[0];
        assert!(note.id.starts_with("glasswork-"), "{note:?}");
        assert_eq!(note.kind, AnnotationKind::StickyNote);
        assert_eq!(note.subtype, "Text");
        assert_eq!(note.rect, [72.0, 600.0, 92.0, 620.0]);
        assert_eq!(
            note.contents_read_back.as_deref(),
            Some("Check this figure")
        );
        assert_eq!(note.author_read_back.as_deref(), Some("Tester"));
        assert!(note.has_appearance, "{note:?}");
        assert_eq!(
            note.visible_in_render,
            AnnotationVisibility::Visible,
            "{note:?}"
        );
        let saved = annotations(&output).unwrap();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].printed, "the Print flag must be set: {saved:?}");
        assert_eq!(saved[0].id.as_deref(), Some(note.id.as_str()));
        assert!(saved[0].created.is_some() && saved[0].modified.is_some());
    }

    #[test]
    fn annotate_highlight_over_searched_text_uses_acrobat_quad_order_and_changes_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let ops = vec![AnnotationOp::Highlight(markup("rose"))];
        let (output, report) = document.annotate(&ops).unwrap();
        let highlight = &report.annotations[0];
        assert_eq!(highlight.subtype, "Highlight");
        assert_eq!(highlight.quads.len(), 1, "{highlight:?}");
        let [x1, y1, x2, y2, x3, y3, x4, y4] = highlight.quads[0];
        let [left, bottom, right, top] = highlight.rect;
        // (l,t) (r,t) (l,b) (r,b): upper-left, upper-right, lower-left, lower-right.
        assert!(
            (x1 - left).abs() < 0.6 && (y1 - top).abs() < 0.6,
            "{highlight:?}"
        );
        assert!(
            (x2 - right).abs() < 0.6 && (y2 - top).abs() < 0.6,
            "{highlight:?}"
        );
        assert!(
            (x3 - left).abs() < 0.6 && (y3 - bottom).abs() < 0.6,
            "{highlight:?}"
        );
        assert!(
            (x4 - right).abs() < 0.6 && (y4 - bottom).abs() < 0.6,
            "{highlight:?}"
        );
        // The hit sits on the first line, right of "net revenue".
        assert!(
            left > 200.0 && top < 720.0 && bottom > 690.0,
            "{highlight:?}"
        );
        assert!(highlight.has_appearance, "{highlight:?}");
        assert_eq!(
            highlight.visible_in_render,
            AnnotationVisibility::Visible,
            "{highlight:?}"
        );
        assert_eq!(output.annotations().unwrap().len(), 7);

        // Informational: the crate's own quad order, measured rather than
        // assumed. `PdfQuadPoints::from_rect` emits counter-clockwise from
        // the bottom-left; the scout predicted pdfium's generator would read
        // that as a zero-width box. Measured 2026-09-07 on the shipped
        // dylib: a 13 px sliver against 398 px for the Acrobat order — just
        // over the 6 px visibility floor, so `color_changed` alone would
        // have passed it. The counts are what to compare.
        let _guard = crate::operation_guard();
        let baseline = rect_rgb_pixels(document.inner(), 0, highlight.rect).unwrap();
        let acrobat_order_px = changed_pixels(
            &baseline,
            &rect_rgb_pixels(output.inner(), 0, highlight.rect).unwrap(),
        );
        let scratch = document.scratch().unwrap();
        {
            let mut page = scratch.pages().get(0).unwrap();
            page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
            let mut crate_order = page
                .annotations_mut()
                .create_highlight_annotation()
                .unwrap();
            crate_order.set_bounds(pdf_rect(highlight.rect)).unwrap();
            crate_order
                .attachment_points_mut()
                .create_attachment_point_at_end(PdfQuadPoints::from_rect(&pdf_rect(highlight.rect)))
                .unwrap();
            crate_order
                .set_stroke_color(PdfColor::new(255, 235, 60, 255))
                .unwrap();
            page.render_with_config(
                &PdfRenderConfig::new().set_target_width(VERIFY_RENDER_WIDTH_PX),
            )
            .unwrap();
        }
        let crate_order_output = save_as_document(&scratch, document.hooks(), None).unwrap();
        let now = rect_rgb_pixels(crate_order_output.inner(), 0, highlight.rect).unwrap();
        eprintln!(
            "highlight quad order: PdfQuadPoints::from_rect changed {} px, Acrobat order \
             changed {acrobat_order_px} px (colour change: crate {}, Acrobat true)",
            changed_pixels(&baseline, &now),
            color_changed(&baseline, &now)
        );
    }

    #[test]
    fn annotation_appearance_matrix_is_measured() {
        // For every kind: create → save without the pre-save render (A) and
        // create → render → save (B). Reports has_appearance (objects in the
        // reopened /AP), a byte grep for /AP, and the RGB pixel change. The
        // shipped path is B; it must yield an appearance for every non-link
        // kind or the receipt could not honestly say "visible".
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let bytes = std::fs::read(&source).unwrap();
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let cases: Vec<(&str, AnnotationOp)> = vec![
            ("square", square([300.0, 600.0, 400.0, 650.0], false, 1.0)),
            (
                "highlight",
                AnnotationOp::Highlight(markup("Account Number")),
            ),
            (
                "underline",
                AnnotationOp::Underline(markup("Account Number")),
            ),
            (
                "strikeout",
                AnnotationOp::Strikeout(markup("Account Number")),
            ),
            ("sticky_note", note(1, [500.0, 700.0], "matrix")),
            (
                "free_text",
                free_text([72.0, 500.0, 300.0, 520.0], "matrix free text"),
            ),
            (
                "link",
                link([72.0, 640.0, 200.0, 660.0], "https://example.com/matrix"),
            ),
        ];
        let mut rows = Vec::new();
        let mut shipped_ok = true;
        for (name, op) in &cases {
            let mut cells = Vec::new();
            for (variant, mode) in [
                ("A save-only", PreSaveRender::Skip),
                ("B render-then-save", PreSaveRender::Render),
            ] {
                let (output, report) = document
                    .annotate_with(std::slice::from_ref(op), mode)
                    .unwrap();
                let outcome = &report.annotations[0];
                let ap_in_bytes = output
                    .bytes()
                    .unwrap()
                    .windows(3)
                    .filter(|w| *w == b"/AP")
                    .count();
                // The pixel diff GlassWork's own renderer sees. In variant A
                // this is pdfium generating the appearance at render time on
                // the reopened bytes — visible here, blank in a strict viewer
                // — which is exactly why has_appearance is the bytes truth.
                let changed = {
                    let _guard = crate::operation_guard();
                    let was = rect_rgb_pixels(document.inner(), 0, outcome.rect).unwrap();
                    let now = rect_rgb_pixels(output.inner(), 0, outcome.rect).unwrap();
                    changed_pixels(&was, &now)
                };
                cells.push(format!(
                    "{variant}: has_appearance={} /AP-in-bytes={ap_in_bytes} changed_px={changed} visible={:?}",
                    outcome.has_appearance, outcome.visible_in_render
                ));
                if mode == PreSaveRender::Render && *name != "link" {
                    shipped_ok &= outcome.has_appearance
                        && outcome.visible_in_render == AnnotationVisibility::Visible;
                }
            }
            rows.push(format!("{name:12} | {}", cells.join(" | ")));
        }
        eprintln!("annotation appearance matrix:\n{}", rows.join("\n"));
        assert!(
            shipped_ok,
            "the shipped path (render then save) must yield an appearance and a visible \
             change for every non-link kind:\n{}",
            rows.join("\n")
        );
    }

    #[test]
    fn annotate_free_text_is_a_stamp_with_embedded_text_that_renders_and_reports_fit() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let ops = vec![free_text(
            [72.0, 440.0, 300.0, 470.0],
            "Reviewed by GlassWork",
        )];
        let (output, report) = document.annotate(&ops).unwrap();
        let stamp = &report.annotations[0];
        assert_eq!(stamp.kind, AnnotationKind::FreeText);
        assert_eq!(stamp.subtype, "Stamp", "{stamp:?}");
        assert_eq!(
            stamp.contents_read_back.as_deref(),
            Some("Reviewed by GlassWork")
        );
        assert_eq!(stamp.text_fits, Some(true), "{stamp:?}");
        assert!(stamp.has_appearance, "{stamp:?}");
        assert_eq!(
            stamp.visible_in_render,
            AnnotationVisibility::Visible,
            "{stamp:?}"
        );
        // Documented limit: the stamp's text is not in the selectable layer.
        let text = page_text(output.inner(), 0).unwrap();
        assert!(
            !text.contains("Reviewed by GlassWork"),
            "stamp text must not appear in page text (documented limit): {text:?}"
        );
        assert_eq!(
            output
                .annotations()
                .unwrap()
                .iter()
                .filter(|a| a.kind == AnnotationKind::Stamp)
                .count(),
            1
        );

        // A deliberately narrow rect clips, and a transaction says so.
        let narrow = vec![free_text(
            [72.0, 440.0, 100.0, 452.0],
            "This string is far too long",
        )];
        let transaction = PdfTransaction {
            base_revision: Some(document.revision().unwrap().clone()),
            actor: None,
            edits: vec![PdfOperation::Annotate {
                annotations: narrow,
            }],
        };
        let (_, receipt) = document.apply(&transaction).unwrap();
        let PdfOperationOutcome::Annotate(clipped) = &receipt.steps[0] else {
            panic!("expected an annotate step: {receipt:?}");
        };
        assert_eq!(clipped.annotations[0].text_fits, Some(false), "{clipped:?}");
        assert!(!receipt.verification.passed, "{:?}", receipt.verification);
        assert_eq!(
            receipt.verification.annotations_text_clipped,
            vec![clipped.annotations[0].id.clone()]
        );
    }

    #[test]
    fn annotate_square_underline_and_strikeout_render_with_their_colors_and_opacity() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let mut underline = markup("rose");
        underline.color = Some([0, 128, 0]);
        underline.opacity = 0.5;
        let mut strikeout = markup("Second line");
        strikeout.color = Some([200, 0, 200]);
        let ops = vec![
            square([300.0, 600.0, 400.0, 650.0], true, 0.4),
            AnnotationOp::Underline(underline),
            AnnotationOp::Strikeout(strikeout),
        ];
        let (output, report) = document.annotate(&ops).unwrap();
        for outcome in &report.annotations {
            assert!(outcome.has_appearance, "{outcome:?}");
            assert_eq!(
                outcome.visible_in_render,
                AnnotationVisibility::Visible,
                "{outcome:?}"
            );
        }
        assert_eq!(report.annotations[0].subtype, "Square");
        assert_eq!(report.annotations[1].subtype, "Underline");
        assert_eq!(report.annotations[2].subtype, "StrikeOut");
        assert_eq!(
            report.annotations[0].contents_read_back.as_deref(),
            Some("boxed")
        );

        // Colour and /CA read back from the saved dictionaries. The colour
        // getters fall back to a page-object pun once an appearance exists,
        // so read the dictionary entries the way a viewer does: bytes.
        let saved = String::from_utf8_lossy(&output.bytes().unwrap()).into_owned();
        let stored = |pattern: &str| regex::Regex::new(pattern).unwrap().is_match(&saved);
        // 90/255 = 0.3529…, 220/255 = 0.8627…; pdfium's float formatting
        // may or may not print the leading zero.
        assert!(
            stored(r"/C\s*\[\s*0 0?\.3529\d* 0?\.8627\d*\s*\]"),
            "square stroke colour must be stored as /C: {}",
            saved
                .lines()
                .filter(|l| l.contains("/C"))
                .take(6)
                .collect::<Vec<_>>()
                .join(" | ")
        );
        assert!(
            stored(r"/IC\s*\[\s*0 0?\.3529\d* 0?\.8627\d*\s*\]"),
            "the filled square must store /IC"
        );
        assert!(
            stored(r"/CA\s+0?\.4") && stored(r"/CA\s+0?\.5"),
            "opacity must be stored as /CA: {}",
            saved
                .lines()
                .filter(|l| l.contains("/CA"))
                .take(6)
                .collect::<Vec<_>>()
                .join(" | ")
        );
    }

    #[test]
    fn annotate_link_reads_back_through_page_links_and_refuses_page_targets() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let ops = vec![link(
            [72.0, 560.0, 200.0, 580.0],
            "https://example.com/report",
        )];
        let (output, report) = document.annotate(&ops).unwrap();
        let outcome = &report.annotations[0];
        assert_eq!(outcome.subtype, "Link");
        assert_eq!(
            outcome.link_read_back,
            Some(super::super::PdfLinkTarget::ExternalUrl {
                uri: "https://example.com/report".to_string()
            }),
            "{outcome:?}"
        );
        assert!(
            matches!(
                outcome.visible_in_render,
                AnnotationVisibility::NotApplicable { .. }
            ),
            "{outcome:?}"
        );
        let content = output.page_content(1).unwrap();
        assert!(
            content.links.iter().any(|l| l
                .bbox
                .iter()
                .zip([72.0, 560.0, 200.0, 580.0].iter())
                .all(|(a, b)| (a - b).abs() < 0.5)),
            "{:?}",
            content.links
        );
        // Through a transaction, a link is not a failed visibility check.
        let transaction = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![PdfOperation::Annotate {
                annotations: vec![link([72.0, 560.0, 200.0, 580.0], "mailto:x@example.com")],
            }],
        };
        let (_, receipt) = document.apply(&transaction).unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);

        let refused = vec![AnnotationOp::Link(LinkOp {
            page: 1,
            rect: [72.0, 560.0, 200.0, 580.0],
            url: None,
            page_target: Some(3),
        })];
        let error = document.annotate(&refused).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(
            error
                .message
                .contains("internal page links cannot be written")
                && error.message.contains("FPDFAnnot_SetURI"),
            "{error}"
        );
        // The JSON shape an agent would send is refused the same way.
        let shaped: Vec<AnnotationOp> = serde_json::from_value(
            serde_json::json!([{"kind":"link","page":1,"rect":[72,560,200,580],"page_target":3}]),
        )
        .unwrap();
        assert_eq!(
            document.annotate(&shaped).unwrap_err().kind,
            PdfErrorKind::Unsupported
        );
    }

    #[test]
    fn annotate_refuses_bad_input_before_writing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let source = annotated_fixture(dir.path());
        let output = dir.path().join("never.pdf");
        let attempt = |ops: Vec<AnnotationOp>| -> PdfError {
            let error = match annotate(&source, &output, &ops) {
                Err(error) => error,
                Ok(written) => panic!("annotate accepted {ops:?}: {written:?}"),
            };
            assert!(!output.exists(), "no output may exist after a refusal");
            error
        };
        let first = attempt(vec![note(9, [0.0, 0.0], "x")]);
        if first.is_backend_unavailable() {
            eprintln!("Skipping annotate refusal assertions: {first}");
            return;
        }
        // The kind is what a caller branches on; the fragment is the part of
        // the message that tells a person what to change.
        let refused = |error: PdfError, kind: PdfErrorKind, fragment: &str| {
            assert_eq!(error.kind, kind, "{error}");
            assert!(error.message.contains(fragment), "{fragment:?} in {error}");
            error
        };
        let invalid = PdfErrorKind::InvalidRequest;
        refused(first, invalid, "out of range");
        refused(
            attempt(vec![square([100.0, 100.0, 50.0, 200.0], false, 1.0)]),
            invalid,
            "right > left",
        );
        refused(
            attempt(vec![note(1, [10.0, 10.0], "   ")]),
            invalid,
            "non-empty contents",
        );
        refused(
            attempt(vec![link([10.0, 10.0, 50.0, 50.0], "ftp://example.com")]),
            invalid,
            "must start with http",
        );
        let missing = refused(
            attempt(vec![AnnotationOp::Highlight(markup(
                "no such phrase anywhere",
            ))]),
            invalid,
            "not found",
        );
        assert!(missing.message.contains("nothing found"), "{missing}");
        let twice = refused(
            attempt(vec![AnnotationOp::Highlight(markup("net revenue"))]),
            invalid,
            "occurs 2 times",
        );
        assert!(
            twice.message.contains("1: [") && twice.message.contains("2: ["),
            "must list both boxes: {twice}"
        );
        let mut both = markup("rose");
        both.rects = Some(vec![[10.0, 10.0, 20.0, 20.0]]);
        refused(
            attempt(vec![AnnotationOp::Underline(both)]),
            invalid,
            "not both",
        );
        let mut neither = markup("rose");
        neither.text = None;
        refused(
            attempt(vec![AnnotationOp::Strikeout(neither)]),
            invalid,
            "give text",
        );
        let mut wide = SquareOp {
            page: 1,
            rect: [10.0, 10.0, 50.0, 50.0],
            color: [0, 0, 0],
            fill: false,
            stroke_width: 3.0,
            opacity: 1.0,
            contents: None,
            author: "x".to_string(),
        };
        refused(
            attempt(vec![AnnotationOp::Square(wide.clone())]),
            PdfErrorKind::Unsupported,
            "no border setter",
        );
        wide.stroke_width = 1.0;
        wide.opacity = 1.5;
        refused(
            attempt(vec![AnnotationOp::Square(wide)]),
            invalid,
            "between 0 and 1",
        );
        // A good first op does not rescue a bad second one.
        refused(
            attempt(vec![
                note(1, [10.0, 10.0], "fine"),
                note(1, [10.0, 10.0], ""),
            ]),
            invalid,
            "non-empty contents",
        );
        refused(
            annotate(&source, &output, &[]).unwrap_err(),
            invalid,
            "at least one",
        );
        assert!(!output.exists());
    }

    #[test]
    fn annotate_leaves_page_content_and_existing_annotations_alone() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let before = document.annotations().unwrap();
        let text_before = document.page_content(1).unwrap().text_spans;
        let census_before = document.text_census().unwrap();
        let ops = vec![
            note(1, [72.0, 300.0], "left alone?"),
            AnnotationOp::Highlight(markup("rose")),
        ];
        let (output, report) = document.annotate(&ops).unwrap();
        assert_eq!(report.annotations_before, before.len());
        assert_eq!(report.annotations_after, before.len() + 2);
        let after = output.annotations().unwrap();
        assert_eq!(after.len(), before.len() + 2);
        // Manual regeneration strategy: the content stream is not rewritten.
        assert_eq!(output.page_content(1).unwrap().text_spans, text_before);
        assert_eq!(output.text_census().unwrap().chars, census_before.chars);
        // The fixture's own annotations survive with contents and rects intact.
        for (was, is) in before.iter().zip(after.iter()) {
            assert_eq!(was.kind, is.kind);
            assert_eq!(was.subtype, is.subtype);
            assert_eq!(was.rect, is.rect, "{is:?}");
            assert_eq!(was.quads, is.quads);
            assert_eq!(was.contents, is.contents);
            assert_eq!(was.author, is.author);
            assert_eq!(was.id, is.id);
        }
        // Measured side effect of the pre-save render, printed not promised:
        // pdfium's generator may also write appearances for pre-existing
        // annotations on touched pages that lacked one.
        let gained = before
            .iter()
            .zip(after.iter())
            .filter(|(was, is)| !was.has_appearance && is.has_appearance)
            .map(|(_, is)| is.subtype.clone())
            .collect::<Vec<_>>();
        eprintln!(
            "pre-existing annotations that gained an /AP from the pre-save render: {gained:?}"
        );
        // And the source handle still reads as before — including
        // has_appearance: the baseline render happens on the scratch parse,
        // so pdfium's generator never filled the source's in-memory /AP.
        assert_eq!(document.annotations().unwrap(), before);
        assert!(
            before
                .iter()
                .any(|info| info.subtype == "Text" && !info.has_appearance),
            "the fixture's AP-less note must still read as AP-less on the source handle"
        );
    }

    /// Two markups over the same word in one call: the second's pixel diff
    /// must not inherit the first's ink. A fully transparent highlight draws
    /// nothing, so it must read NotVisible even though the strikeout under
    /// it changed every pixel in its rect.
    #[test]
    fn annotate_overlapping_rects_are_verified_in_successive_saves() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        let mut transparent = markup("rose");
        transparent.opacity = 0.0;
        let ops = vec![
            AnnotationOp::Strikeout(markup("rose")),
            AnnotationOp::Highlight(transparent),
            AnnotationOp::Underline(markup("Second line")),
        ];
        let plans = {
            let _guard = crate::operation_guard();
            plan_annotations(document.inner(), &ops).unwrap()
        };
        assert_eq!(
            overlap_layers(&plans),
            vec![vec![0, 2], vec![1]],
            "the transparent highlight overlaps the strikeout and must wait for its own save"
        );
        let before = document.annotations().unwrap().len();
        let (output, report) = document.annotate(&ops).unwrap();
        assert_eq!(report.annotations_after, before + 3);
        assert_eq!(output.annotations().unwrap().len(), before + 3);
        let [strikeout, highlight, underline] = report.annotations.as_slice() else {
            panic!("three outcomes in request order: {:?}", report.annotations);
        };
        assert_eq!(strikeout.subtype, "StrikeOut");
        assert_eq!(highlight.subtype, "Highlight");
        assert_eq!(underline.subtype, "Underline");
        assert_eq!(strikeout.visible_in_render, AnnotationVisibility::Visible);
        assert_eq!(underline.visible_in_render, AnnotationVisibility::Visible);
        assert_eq!(
            highlight.visible_in_render,
            AnnotationVisibility::NotVisible,
            "a transparent highlight draws nothing; the strikeout's ink must not be credited \
             to it: {highlight:?}"
        );
        // The trap, measured: against the SOURCE render the highlight's rect
        // did change — the strikeout is inside it — which is exactly what a
        // single-save diff would have reported as visible.
        let _guard = crate::operation_guard();
        let source_crop = rect_rgb_pixels(document.inner(), 0, highlight.rect).unwrap();
        let output_crop = rect_rgb_pixels(output.inner(), 0, highlight.rect).unwrap();
        assert!(
            color_changed(&source_crop, &output_crop),
            "the sibling strikeout must have changed pixels inside the highlight's rect"
        );
    }

    /// Unknown fields are refused, not defaulted: a misspelled `colour` or an
    /// `opacity` on a sticky note would otherwise be silently dropped while
    /// the receipt reported success.
    #[test]
    fn annotation_ops_refuse_unknown_fields() {
        let cases = [
            (
                r#"{"kind":"sticky_note","page":1,"at":[10,10],"contents":"x","colour":[1,2,3]}"#,
                "colour",
            ),
            (
                r#"{"kind":"sticky_note","page":1,"at":[10,10],"contents":"x","opacity":0.5}"#,
                "opacity",
            ),
            (
                r#"{"kind":"highlight","page":1,"text":"x","fill":true}"#,
                "fill",
            ),
            (
                r#"{"kind":"square","page":1,"rect":[1,1,2,2],"stroke":[1,2,3]}"#,
                "stroke",
            ),
            (
                r#"{"kind":"free_text","page":1,"rect":[1,1,2,2],"contents":"x","font":"Inter"}"#,
                "font",
            ),
            (
                r#"{"kind":"link","page":1,"rect":[1,1,2,2],"url":"https://a.b","title":"t"}"#,
                "title",
            ),
        ];
        for (json, field) in cases {
            let error = serde_json::from_str::<AnnotationOp>(json)
                .err()
                .unwrap_or_else(|| panic!("{json} must be refused"))
                .to_string();
            assert!(error.contains(field), "{json}: {error}");
        }
        // The tag itself is not an unknown field, and every documented
        // optional field parses.
        for json in [
            r#"{"kind":"sticky_note","page":1,"at":[10,10],"contents":"x","author":"a","color":[1,2,3]}"#,
            r#"{"kind":"free_text","page":1,"rect":[1,1,2,2],"contents":"x","size":9,"author":"a","color":[1,2,3]}"#,
            r#"{"kind":"underline","page":1,"rects":[[1,1,2,2]],"color":[1,2,3],"opacity":0.5,"contents":"c","author":"a"}"#,
            r#"{"kind":"square","page":1,"rect":[1,1,2,2],"color":[1,2,3],"fill":true,"opacity":0.5,"contents":"c","author":"a"}"#,
            r#"{"kind":"link","page":1,"rect":[1,1,2,2],"url":"https://a.b"}"#,
        ] {
            serde_json::from_str::<AnnotationOp>(json)
                .unwrap_or_else(|error| panic!("{json}: {error}"));
        }
    }

    /// Physical footprint of this process in bytes (macOS), the number the
    /// leak was measured with.
    #[cfg(target_os = "macos")]
    fn phys_footprint() -> u64 {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
        let status = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as libc::c_int,
                libc::RUSAGE_INFO_V2,
                info.as_mut_ptr().cast(),
            )
        };
        assert_eq!(status, 0, "proc_pid_rusage failed");
        unsafe { info.assume_init() }.ri_phys_footprint
    }

    /// The typed annotation structs pdfium-render returns from `create_*`
    /// have no Drop; before `close()` every free_text annotate leaked the
    /// stamp context — and with it the embedded 411,640-byte Inter face —
    /// at 316–376 KB per call (measured: `[1016, 376, 351, 330, 340, 316]`
    /// KB/call over 6 rounds × 40 calls; `[86, 0, 0, 0, 1, 38]` once closed).
    /// The bound is the minimum round, so other tests allocating in parallel
    /// can only push a round up, never hide a leak of this size.
    ///
    /// macOS only, because `phys_footprint` is: the test is not compiled
    /// elsewhere rather than printing a skip on every other platform.
    #[cfg(target_os = "macos")]
    #[test]
    fn annotate_releases_every_annotation_context() {
        let dir = tempfile::tempdir().unwrap();
        let Some(document) = annotated_document(dir.path()) else {
            return;
        };
        const ROUNDS: usize = 6;
        const CALLS: usize = 40;
        const MAX_KB_PER_CALL: u64 = 150;
        let op = free_text([72.0, 300.0, 300.0, 320.0], "does this leak?");
        let ops = std::slice::from_ref(&op);
        // Warm the allocator and pdfium's caches before measuring.
        for _ in 0..10 {
            document.annotate(ops).unwrap();
        }
        let mut per_call_kb = Vec::with_capacity(ROUNDS);
        for _ in 0..ROUNDS {
            let start = phys_footprint();
            for _ in 0..CALLS {
                let (output, report) = document.annotate(ops).unwrap();
                assert_eq!(report.annotations.len(), 1);
                drop(output);
            }
            let growth = phys_footprint().saturating_sub(start);
            per_call_kb.push(growth / 1024 / CALLS as u64);
        }
        eprintln!("free_text annotate footprint growth per call, KB: {per_call_kb:?}");
        let steady = per_call_kb.iter().copied().min().unwrap();
        assert!(
            steady < MAX_KB_PER_CALL,
            "every round grew by at least {steady} KB per annotate call — annotation \
             contexts are leaking again: {per_call_kb:?}"
        );
    }

    /// Guard for the colour-ordering trap: `FPDFAnnot_SetColor` refuses
    /// once an appearance stream exists and the crate then reinterprets the
    /// annotation handle as a page object. Every annotation colour setter in
    /// production code must therefore live inside `style_annotation`, which
    /// creation calls before any render or object append.
    #[test]
    fn annotation_colors_are_only_set_here() {
        let production = crate::test_support::rust_sources("write")
            .iter()
            .map(|path| {
                crate::test_support::production_source(&std::fs::read_to_string(path).unwrap())
            })
            .collect::<Vec<_>>()
            .join("\n");
        let helper_start = production
            .find("fn style_annotation<")
            .expect("helper present");
        let helper_end = helper_start + production[helper_start..].find("\n}\n").unwrap();
        let outside = format!(
            "{}{}",
            &production[..helper_start],
            &production[helper_end..]
        );
        // The overlay text object's `set_fill_color` is a page-object call,
        // not an annotation call; count only calls on `annotation`.
        for setter in ["annotation.set_stroke_color(", "annotation.set_fill_color("] {
            assert!(
                !outside.contains(setter),
                "{setter} must only be called inside style_annotation"
            );
            assert!(
                !outside
                    .replace([' ', '\n'], "")
                    .contains(&setter.replace(' ', "")),
                "{setter} must only be called inside style_annotation (whitespace-folded)"
            );
        }
        assert!(
            production[helper_start..helper_end].contains(".set_stroke_color(")
                && production[helper_start..helper_end].contains(".set_fill_color(")
        );
    }
}
