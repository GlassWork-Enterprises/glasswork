use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::leak_scan::{image_key, image_keys, ByteScan, Place};
use super::pages::OUTLINE_COUNT_CAP;
use super::stamps::{page_frame, validate_rect};
use super::*;
use crate::PdfVerificationStatus;

// ---------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------
//
// Redaction removes page objects, it does not cover them. Each object that
// meets an area is classified by where it draws: a text object by the
// union of its glyph boxes, anything else by its bounds. One wholly inside
// an area is removed. One that crosses an area's edge cannot be cut — a
// glyph cannot be split, and a text object is usually a whole line (measured
// 2026-09-30: 36 text objects for 1,086 characters in a LibreOffice export,
// 66 for 1,093 in a Word export) — so it is refused by default, naming it,
// or removed whole with `remove_whole_object`, which reports the text lost
// outside the areas. A form XObject is removed only whole, when it lies
// wholly inside an area; one that crosses an edge is always refused, since
// its nested content cannot be partly removed. Annotations that meet an
// area are removed with their pop-ups; a widget is refused (redaction
// refuses a document with form fields: flatten it first).
//
// Removed objects are marked inactive, which PDFium's content generator
// leaves out (`FPDFPage_RemoveObject` hands back an object whose drop
// destroys it twice in pdfium-render 0.9.1: measured 2026-09-30, SIGSEGV),
// a fill rectangle is drawn over each area, and the page content is
// regenerated, which also prunes the resources nothing draws any more. The
// pages are then copied into a new document (a sanitizing rebuild), so only
// what a page reaches survives: orphaned streams, earlier revisions,
// `/Info`, the document's XMP metadata, JavaScript and attachments, the
// outline and every other catalog entry are dropped, and the report lists
// what was. The copy keeps every entry of a page's own dictionary, and
// PDFium cannot remove one (measured 2026-09-30: `/PieceInfo`, `/Thumb`,
// `/AA` and a page's `/Metadata` all survived), so a page with an entry
// beyond its boxes, content, resources, annotations and group is refused
// (`leak_scan::PAGE_KEYS_KEPT`). Annotations outside the areas are kept
// whole, their actions included.
//
// PDFium rewrites a content stream it regenerates from that stream's
// objects, and the rewrite is not faithful for every producer (measured
// 2026-09-30): it drops `Tc` character spacing, so a Word export's kept
// lines shift, and it gives two same-named font subsets one resource, so a
// LibreOffice export's bold run draws with the other subset's glyphs. The
// render check fails such an output; nothing false is claimed, but those
// documents cannot be redacted to `passed` through PDFium's writer.
//
// Three checks run on the saved output, and only all three passing passes:
// extraction (nothing extracts inside an area; each removed text extracts
// fewer times by what was removed), raw bytes (no page entry outside the
// kept set; no removed text is stored as characters, in a string or as
// plain bytes in any decoded stream, more often than the output shows it;
// no removed image's stream, keyed by its decoded data, stays drawn or in
// the file beyond what the source draws outside the areas; no embedded font
// still drawing kept text drew characters only removed text drew) and
// render (each area renders in the fill colour; nothing outside the areas,
// and outside objects removed whole, changed). A check that cannot run makes
// the result `incomplete`, never `passed`: text a font stores as glyph codes
// (CID/Identity-H or a custom encoding, which every Word, LibreOffice and
// Chromium export measured uses) cannot be searched for in the bytes, and a
// shared font's glyphs cannot be removed (PDFium cannot re-subset a font).

/// What happens to an object that crosses an area's edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum StraddlePolicy {
    /// Refuse the redaction, naming the object and its bounds (default).
    #[default]
    Refuse,
    /// Remove the whole object, including what it draws outside the area;
    /// the report lists that collateral.
    RemoveWholeObject,
}

/// One rectangle to redact.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RedactArea {
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    /// `[left, bottom, right, top]` in PDF points, origin bottom-left.
    pub rect: [f32; 4],
}

/// Remove what lies under rectangles, fill them, rebuild the file, and
/// prove the removal three ways.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Redaction: removes every object wholly inside an area and every \
                       annotation meeting one, fills each area, and rebuilds the file from its \
                       pages (the document's outline, /Info, XMP metadata, JavaScript and \
                       attachments are dropped). A text object crossing an area's edge (a line \
                       usually is one object) is refused unless text_policy is \
                       remove_whole_object; images and vector graphics follow graphics_policy. \
                       Refuses a PDF with form fields (flatten first) or with page entries the \
                       rebuild would copy unchanged (/PieceInfo, /Thumb, /AA, a page's \
                       /Metadata), and must be a transaction's last edit. passed only when \
                       extraction, raw-byte and render checks all pass; text in CID or \
                       custom-encoded fonts, or a font still drawing kept text that drew \
                       characters only removed text drew, leaves raw_bytes incomplete."
    )
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct RedactOp {
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub areas: Vec<RedactArea>,
    /// RGB, 0-255.
    #[serde(default = "default_fill")]
    pub fill: [u8; 3],
    /// For a text object that crosses an area's edge.
    #[serde(default)]
    pub text_policy: StraddlePolicy,
    /// For an image, vector path or shading that crosses an area's edge.
    #[serde(default)]
    pub graphics_policy: StraddlePolicy,
}

fn default_fill() -> [u8; 3] {
    [0, 0, 0]
}

/// What kind of thing a redaction removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RedactedKind {
    Text,
    Image,
    /// A vector path: lines, rules, filled shapes.
    Vector,
    Shading,
    /// A form XObject, with everything it draws.
    Form,
    Annotation,
}

/// One removed object or annotation, as the source drew it.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RedactedObject {
    pub page: u32,
    pub kind: RedactedKind,
    /// `[left, bottom, right, top]`: a text object's glyph boxes, united;
    /// an annotation's rect; any other object's bounds.
    pub bounds: [f32; 4],
    /// The text a text object or form XObject drew, or an annotation's
    /// contents.
    pub text: Option<String>,
    /// It reached past every area and was removed whole
    /// (`remove_whole_object`): what it drew outside the areas is gone too.
    pub beyond_areas: bool,
}

/// One of a redaction's three checks. `failed` when it found anything,
/// else `incomplete` when part of it could not run, else `passed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RedactionCheck {
    pub status: PdfVerificationStatus,
    /// What the check found left behind, one sentence each.
    pub findings: Vec<String>,
    /// What it could not check, and why.
    pub not_run: Vec<String>,
}

impl RedactionCheck {
    pub(crate) fn of(findings: Vec<String>, not_run: Vec<String>) -> Self {
        let status = if !findings.is_empty() {
            PdfVerificationStatus::Failed
        } else if !not_run.is_empty() {
            PdfVerificationStatus::Incomplete
        } else {
            PdfVerificationStatus::Passed
        };
        Self {
            status,
            findings,
            not_run,
        }
    }
}

/// How much the checks covered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RedactionCoverage {
    /// Output pages rendered and compared with the source.
    pub pages_rendered: usize,
    /// Output streams whose strings were searched.
    pub streams_searched: usize,
    /// Output streams that could hold text but did not decode.
    pub streams_not_decodable: usize,
    /// Removed texts the raw-byte search could decide.
    pub texts_searched: usize,
    /// Removed images looked for in the output's bytes.
    pub images_checked: usize,
    /// Removed images whose identical stream the source also draws outside
    /// the areas, and the output draws no more often than that: it stays in
    /// the file by design.
    pub images_shown_elsewhere: usize,
    /// Embedded fonts that still draw kept text and drew characters only
    /// removed text drew: their programs and ToUnicode maps may keep those
    /// glyphs (which characters, not their order). Each leaves raw_bytes
    /// `incomplete`, naming the characters.
    pub fonts_keeping_removed_glyphs: Vec<String>,
}

/// A redaction's verdict: `passed` only when extraction, raw bytes and
/// render all passed; `failed` when any failed; otherwise `incomplete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RedactionVerification {
    pub extraction: RedactionCheck,
    pub raw_bytes: RedactionCheck,
    pub render: RedactionCheck,
    pub coverage: RedactionCoverage,
    pub status: PdfVerificationStatus,
    /// Exactly `status == passed`.
    pub passed: bool,
}

impl RedactionVerification {
    pub(crate) fn of(
        extraction: RedactionCheck,
        raw_bytes: RedactionCheck,
        render: RedactionCheck,
        coverage: RedactionCoverage,
    ) -> Self {
        let status = extraction.status.max(raw_bytes.status).max(render.status);
        Self {
            extraction,
            raw_bytes,
            render,
            coverage,
            status,
            passed: status == PdfVerificationStatus::Passed,
        }
    }
}

/// What a redaction removed and proved, measured on the saved output.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RedactReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub page_count: u32,
    pub areas: Vec<RedactArea>,
    pub removed: Vec<RedactedObject>,
    /// Text removed outside the areas because its object reached past them
    /// (`remove_whole_object`), one entry per object.
    pub collateral_text: Vec<String>,
    /// What the sanitizing rebuild dropped, measured on the source and the
    /// output: the outline, `/Info` entries, embedded files, and the
    /// catalog entries named in the source's bytes that the output lacks.
    pub document_level_dropped: Vec<String>,
    pub verification: RedactionVerification,
    pub note: &'static str,
}

const REDACT_NOTE: &str = "Objects wholly inside an area and annotations meeting one are \
     removed, not covered; each area is filled and the file is rebuilt from its pages. passed \
     means extraction, raw-byte and render checks all passed on the saved file. incomplete is \
     not redacted-and-verified: a font that stores text as glyph codes (CID or custom encoding) \
     cannot be searched for in the bytes, and a font still drawing kept text keeps the glyphs of \
     characters only removed text drew (fonts_keeping_removed_glyphs). Redaction is positional: \
     the same words elsewhere (on other lines or pages, or in annotations outside the areas) \
     stay, unflagged.";

/// How many refused objects a refusal names before it counts the rest.
const REFUSAL_NAMES: usize = 12;

/// The fewest non-space characters a removed text needs before a count of
/// it in raw bytes means anything.
const MIN_SEARCHABLE_CHARS: usize = 3;

/// The smallest removed image stream worth searching for.
const MIN_SEARCHABLE_IMAGE_BYTES: usize = 8;

/// The share of an area's inner pixels that must render in the fill
/// colour, in percent.
const FILL_COVERAGE_PERCENT: usize = 99;

/// What a redaction will remove, planned on one parse of its source.
struct RedactPlan {
    /// Per page with areas, 1-based.
    pages: BTreeMap<u32, PagePlan>,
    removed: Vec<RedactedObject>,
    /// Every image a removed object drew.
    images: Vec<DrawnImage>,
    /// The characters removed text drew, per embedded font.
    glyphs: FontGlyphs,
}

/// Characters (whitespace left out) per embedded font, by base name with
/// its subset tag kept: two subsets of one face are two fonts.
type FontGlyphs = BTreeMap<String, BTreeSet<char>>;

/// One image an object draws.
struct DrawnImage {
    page: u32,
    bounds: [f32; 4],
    /// Its stream's size as stored.
    stored_bytes: usize,
    /// Its stream keyed by [`image_key`]; `None` when it did not decode.
    key: Option<[u8; 32]>,
}

/// What an object draws that a leak check follows.
#[derive(Default)]
struct Drawn {
    /// Its text, a form XObject's nested text in order.
    texts: Vec<String>,
    images: Vec<DrawnImage>,
    glyphs: FontGlyphs,
}

#[derive(Default)]
struct PagePlan {
    areas: Vec<[f32; 4]>,
    /// Top-level page object indices to remove.
    objects: Vec<usize>,
    /// `/Annots` indices to remove, pop-ups included.
    annotations: BTreeSet<usize>,
}

impl PdfDocument {
    /// Remove what `op`'s areas cover, fill them, rebuild the file from its
    /// pages and check the result three ways, returning the new document
    /// and the report. `self` is untouched. Refuses a signed or encrypted
    /// document, one whose `/P` denies modifying contents, one with form
    /// fields, one whose pages carry an entry beyond their boxes, content,
    /// resources, annotations and group (the rebuild would copy it
    /// unchanged), and every object crossing an area's edge that the
    /// policies do not remove whole, before anything is written.
    pub fn redact(&self, op: &RedactOp) -> Result<(PdfDocument, RedactReport), PdfError> {
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("redact", PdfWritePermission::ModifyContents)?;
        self.ensure_unencrypted_for_new_document("redact")?;
        self.validate_redaction(op)?;
        let hooks = self.hooks();
        let scratch = self.scratch()?;
        let plan = plan_redaction(&scratch, op, hooks.as_ref())?;
        let [red, green, blue] = op.fill;
        let fill = PdfColor::new(red, green, blue, 255);
        for (&page_number, page_plan) in &plan.pages {
            crate::hooks::check_cancelled(hooks.as_ref())?;
            let mut page = pdfium::page_at(&scratch, page_number as usize)?;
            page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
            let failed = |error: PdfiumError| {
                PdfError::backend(format!("Could not redact page {page_number}: {error}"))
            };
            for &index in &page_plan.objects {
                page.objects()
                    .get(index as PdfPageObjectIndex)
                    .and_then(|mut object| object.set_inactive())
                    .map_err(failed)?;
            }
            for &[left, bottom, right, top] in &page_plan.areas {
                page.objects_mut()
                    .create_path_object_rect(
                        PdfRect::new_from_values(bottom, left, top, right),
                        None,
                        None,
                        Some(fill),
                    )
                    .map_err(failed)?;
            }
            page.regenerate_content().map_err(failed)?;
            let annotations = page.annotations_mut();
            for &index in page_plan.annotations.iter().rev() {
                let annotation = annotations.get(index).map_err(failed)?;
                annotations.delete_annotation(annotation).map_err(failed)?;
            }
        }
        // The sanitizing rebuild: only what the pages reach is copied.
        let mut rebuilt = backend::create_document()?;
        rebuilt
            .pages_mut()
            .copy_pages_from_document(&scratch, &format!("1-{}", self.page_count()), 0)
            .map_err(|error| {
                PdfError::backend(format!("Could not rebuild the redacted pages: {error}"))
            })?;
        drop(scratch);
        // Encrypted sources are refused above: the output needs no password.
        let output = save_as_document(&rebuilt, hooks, None)?;
        drop(rebuilt);
        let output_scan = ByteScan::of(&output.bytes()?);
        let page_keys = output_scan.page_keys_not_kept();
        if !page_keys.is_empty() {
            return Err(PdfError::unsupported(format!(
                "redact refused: a page carries {}, which the rebuild would copy unchanged \
                 (PDFium's page import keeps every page entry and cannot remove one). Such an \
                 entry can hold what the page showed before redaction: an application's \
                 private copy of it, a thumbnail, actions or metadata. Nothing was written. \
                 Re-export the PDF without them (for example, print it to a new PDF) and \
                 redact that copy.",
                page_keys.join(", ")
            )));
        }
        let source_scan = ByteScan::of(&self.bytes()?);
        let verification = self.check_redaction(op, &plan, &output, &source_scan, &output_scan)?;
        let report = RedactReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            page_count: output.page_count() as u32,
            areas: op.areas.clone(),
            collateral_text: plan
                .removed
                .iter()
                .filter(|object| object.beyond_areas)
                .filter_map(|object| object.text.clone())
                .collect(),
            removed: plan.removed,
            document_level_dropped: dropped_by_rebuild(self, &output, &source_scan, &output_scan),
            verification,
            note: REDACT_NOTE,
        };
        Ok((output, report))
    }

    /// `redact`'s three checks on `output`, a document that claims to be
    /// this one with `op` applied: `report` with its verification and its
    /// dropped list measured on `output` instead. The plan is made again on
    /// this document, as `redact` made it.
    pub(crate) fn recheck_redaction(
        &self,
        op: &RedactOp,
        report: &RedactReport,
        output: &PdfDocument,
    ) -> Result<RedactReport, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let plan = plan_redaction(&self.scratch()?, op, self.hooks().as_ref())?;
        let source_scan = ByteScan::of(&self.bytes()?);
        let output_scan = ByteScan::of(&output.bytes()?);
        Ok(RedactReport {
            output_revision: output.revision()?.clone(),
            verification: self.check_redaction(op, &plan, output, &source_scan, &output_scan)?,
            document_level_dropped: dropped_by_rebuild(self, output, &source_scan, &output_scan),
            ..report.clone()
        })
    }

    /// Refuse more areas than `limits.max_redact_areas`, areas that are not
    /// rects on a page's visible box, and a document with form fields, whose
    /// AcroForm the rebuild would drop and whose fields drawn from it would
    /// vanish (measured 2026-09-30 on the representative form: 2,488 pixels
    /// lost). Caller holds the guard.
    fn validate_redaction(&self, op: &RedactOp) -> Result<(), PdfError> {
        if op.areas.is_empty() {
            return Err(PdfError::invalid("redact needs at least one area"));
        }
        let limit = PdfLimits::CURRENT.max_redact_areas;
        if op.areas.len() > limit {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "redact has {} areas; the limit (limits.max_redact_areas) is {limit}. \
                     Nothing was written.",
                    op.areas.len()
                ),
            ));
        }
        for area in &op.areas {
            validate_rect("redact", area.page, area.rect)?;
            page_index(area.page, self.page_count() as PdfPageIndex)?;
            let (_, visible) = page_frame(&pdfium::page_at(self.inner(), area.page as usize)?);
            if !overlay::rects_overlap(visible, area.rect) {
                return Err(PdfError::invalid(format!(
                    "redact area {:?} on page {} lies outside the page's visible box \
                     {visible:?}. Nothing was written.",
                    area.rect, area.page
                )));
            }
        }
        let fields = self.form_fields()?;
        if let Some(field) = fields.first() {
            return Err(PdfError::unsupported(format!(
                "redact refused: this PDF has {} form field(s) (first: {:?} on page {}). The \
                 rebuild that proves the removal drops the AcroForm, so fields would stop \
                 working and those drawn from their values would vanish. Flatten first (a \
                 flatten edit before redact in the same transaction), then redact. Nothing was \
                 written.",
                fields.len(),
                field.name,
                field.page
            )));
        }
        Ok(())
    }

    /// The three checks, on `output`, against a fresh parse of this
    /// document. Caller holds the guard.
    fn check_redaction(
        &self,
        op: &RedactOp,
        plan: &RedactPlan,
        output: &PdfDocument,
        source_scan: &ByteScan,
        output_scan: &ByteScan,
    ) -> Result<RedactionVerification, PdfError> {
        let hooks = self.hooks().as_ref();
        let source = self.scratch()?;
        let mut coverage = RedactionCoverage {
            pages_rendered: 0,
            streams_searched: output_scan.streams_searched,
            streams_not_decodable: output_scan.streams_not_decodable,
            texts_searched: 0,
            images_checked: 0,
            images_shown_elsewhere: 0,
            fonts_keeping_removed_glyphs: Vec::new(),
        };

        // Extraction, on the pages with areas.
        let mut findings = Vec::new();
        for (&page_number, page_plan) in &plan.pages {
            crate::hooks::check_cancelled(hooks)?;
            let kept =
                pdfium::boxed_glyphs(&pdfium::page_at(output.inner(), page_number as usize)?);
            for (number, area) in page_plan.areas.iter().enumerate() {
                // The plan's own test: a glyph meets an area as an object does.
                let inside: String = kept
                    .iter()
                    .filter(|(_, bbox)| overlay::rects_overlap(*area, *bbox))
                    .map(|(ch, _)| *ch)
                    .collect();
                if !inside.is_empty() {
                    findings.push(format!(
                        "page {page_number}: {inside:?} still extracts inside area {} {area:?}",
                        number + 1
                    ));
                }
            }
            let before = normalize(&page_text(&source, page_number as PdfPageIndex - 1)?);
            let after = normalize(&page_text(output.inner(), page_number as PdfPageIndex - 1)?);
            let removed: Vec<String> = plan
                .removed
                .iter()
                .filter(|object| {
                    object.page == page_number && object.kind != RedactedKind::Annotation
                })
                .filter_map(|object| object.text.as_deref().map(normalize))
                .filter(|text| !text.is_empty())
                .collect();
            for text in removed.iter().collect::<BTreeSet<_>>() {
                let taken: usize = removed
                    .iter()
                    .map(|other| other.matches(text.as_str()).count())
                    .sum();
                let allowed = before.matches(text.as_str()).count().saturating_sub(taken);
                let found = after.matches(text.as_str()).count();
                if found > allowed {
                    findings.push(format!(
                        "page {page_number}: removed text {text:?} still extracts {found} \
                         time(s); at most {allowed} expected"
                    ));
                }
            }
        }
        let extraction = RedactionCheck::of(findings, Vec::new());

        // Raw bytes: page entries, text, images, then fonts.
        let (mut findings, mut not_run) = (Vec::new(), Vec::new());
        let page_keys = output_scan.page_keys_not_kept();
        if !page_keys.is_empty() {
            findings.push(format!(
                "a page dictionary of the output keeps {}, which the redaction does not clean \
                 and which can hold what the page showed before (private application data, a \
                 thumbnail, actions, metadata)",
                page_keys.join(", ")
            ));
        }
        if output_scan.streams_not_decodable > 0 {
            not_run.push(format!(
                "{} stream(s) of the output did not decode, so their bytes were not searched",
                output_scan.streams_not_decodable
            ));
        }
        let source_text = normalize(&self.plain_text()?);
        let shown = shown_text(output)?;
        let mut texts = BTreeMap::<String, bool>::new();
        for object in &plan.removed {
            let Some(text) = object.text.as_deref().map(normalize) else {
                continue;
            };
            if !text.is_empty() {
                // Annotation contents are text strings, never glyph codes.
                let calibrated = object.kind != RedactedKind::Annotation;
                *texts.entry(text).or_insert(calibrated) &= calibrated;
            }
        }
        for (text, calibrated) in texts {
            if text.chars().filter(|ch| !ch.is_whitespace()).count() < MIN_SEARCHABLE_CHARS {
                not_run.push(format!(
                    "removed text {text:?} is shorter than {MIN_SEARCHABLE_CHARS} characters, \
                     too short to tell apart in raw bytes"
                ));
                continue;
            }
            let visible: usize = shown
                .iter()
                .map(|shown| shown.matches(text.as_str()).count())
                .sum();
            // Plain bytes, whatever the font stores: an application's own
            // copy of the text (private page data, a script) is found here.
            let plain = output_scan.count_plain(&text);
            if plain > visible {
                findings.push(format!(
                    "the output's streams still hold removed text {text:?} as plain bytes \
                     {plain} time(s); its pages and annotations show it {visible}"
                ));
            }
            if calibrated {
                let stored = source_scan.count_in(&text, &[Place::Content]);
                let extracted = source_text.matches(text.as_str()).count().max(1);
                if stored < extracted {
                    not_run.push(format!(
                        "removed text {text:?} is stored as font codes, not characters (a \
                         CID/Identity-H font, a custom encoding, or split by positioning), so \
                         the raw-byte search cannot see it"
                    ));
                    continue;
                }
            }
            coverage.texts_searched += 1;
            let stored = output_scan.count_everywhere(&text);
            if stored > visible {
                findings.push(format!(
                    "the output's bytes still store removed text {text:?} {stored} time(s); its \
                     pages and annotations show it {visible}"
                ));
            }
        }
        // An image the source also draws outside the areas stays in the
        // file by design; the output may draw it that often, and no more.
        // Images are keyed as `image_key` compares them, so one PDFium
        // re-encoded on save (an unfiltered stream becomes Flate) still
        // matches.
        if !plan.images.is_empty() {
            let (drawn_before, _) = image_streams(&source, hooks)?;
            let (drawn_after, drawn_not_decodable) = image_streams(output.inner(), hooks)?;
            let stored = image_keys(&output.bytes()?);
            let not_decodable = drawn_not_decodable + stored.not_decodable;
            if not_decodable > 0 {
                not_run.push(format!(
                    "{not_decodable} image stream(s) of the output did not decode, so a removed \
                     image could not be told apart from them"
                ));
            }
            let mut removed_draws = HashMap::<[u8; 32], usize>::new();
            for key in plan.images.iter().filter_map(|image| image.key) {
                *removed_draws.entry(key).or_default() += 1;
            }
            for image in &plan.images {
                let (page, bounds) = (image.page, image.bounds);
                if image.stored_bytes < MIN_SEARCHABLE_IMAGE_BYTES {
                    not_run.push(format!(
                        "the image removed from page {page} at {bounds:?} is {} bytes, too small \
                         to search for",
                        image.stored_bytes
                    ));
                    continue;
                }
                let Some(key) = image.key else {
                    not_run.push(format!(
                        "the image removed from page {page} at {bounds:?} did not decode, so it \
                         could not be looked for"
                    ));
                    continue;
                };
                coverage.images_checked += 1;
                let kept = drawn_before
                    .get(&key)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(removed_draws[&key]);
                let drawn = drawn_after.get(&key).copied().unwrap_or(0);
                if drawn > kept {
                    findings.push(format!(
                        "the image removed from page {page} at {bounds:?} is still drawn: the \
                         output draws its stream {drawn} time(s), the source outside the areas \
                         {kept}"
                    ));
                } else if drawn > 0 {
                    coverage.images_shown_elsewhere += 1;
                } else if stored.keys.contains(&key) {
                    findings.push(format!(
                        "the image removed from page {page} at {bounds:?} is still in the file"
                    ));
                }
            }
        }
        // An embedded font that still draws kept text keeps its whole
        // program and ToUnicode map (PDFium cannot re-subset one), so a
        // character only removed text drew may stay as a glyph: which
        // characters, not their order. A font no kept text draws leaves the
        // page's resources on regeneration and the file with the rebuild.
        if !plan.glyphs.is_empty() {
            let kept = glyphs_drawn(output.inner(), hooks, &plan.glyphs)?;
            for (font, removed) in &plan.glyphs {
                let Some(kept) = kept.get(font) else {
                    continue;
                };
                let only: String = removed.difference(kept).collect();
                if !only.is_empty() {
                    not_run.push(format!(
                        "embedded font {font:?} still draws kept text, so its glyphs and \
                         ToUnicode map may keep {only:?}, which only removed text drew; PDFium \
                         cannot re-subset a font, so their absence could not be checked"
                    ));
                    coverage.fonts_keeping_removed_glyphs.push(font.clone());
                }
            }
        }
        let raw_bytes = RedactionCheck::of(findings, not_run);

        // Render, every page: the rebuild touches them all.
        let (mut findings, mut not_run) = (Vec::new(), Vec::new());
        for page_number in 1..=output.page_count() as u32 {
            crate::hooks::check_cancelled(hooks)?;
            let areas = plan
                .pages
                .get(&page_number)
                .map(|plan| plan.areas.clone())
                .unwrap_or_default();
            let allowed: Vec<[f32; 4]> = areas
                .iter()
                .copied()
                .chain(
                    plan.removed
                        .iter()
                        .filter(|object| object.page == page_number && object.beyond_areas)
                        .map(|object| object.bounds),
                )
                .collect();
            let fills: Vec<([f32; 4], [u8; 3])> =
                areas.iter().map(|area| (*area, op.fill)).collect();
            let index = page_number as PdfPageIndex - 1;
            let raster = match redaction_raster(&source, output.inner(), index, &allowed, &fills) {
                Ok(raster) => raster,
                Err(error) if error.kind == PdfErrorKind::LimitExceeded => {
                    not_run.push(format!(
                        "page {page_number} is past the verification render budget: {error}"
                    ));
                    continue;
                }
                Err(error) => return Err(error),
            };
            coverage.pages_rendered += 1;
            let Some(raster) = raster else {
                findings.push(format!(
                    "page {page_number} renders at another size than the source's"
                ));
                continue;
            };
            if raster.changed_outside >= MIN_COLOR_PIXELS {
                findings.push(format!(
                    "page {page_number}: {} pixel(s) changed outside the areas and the objects \
                     removed whole",
                    raster.changed_outside
                ));
            }
            for (number, ((matching, total), area)) in raster.fills.iter().zip(&areas).enumerate() {
                if *total == 0 {
                    not_run.push(format!(
                        "page {page_number} area {} {area:?} covers no whole pixel at the \
                         verification width",
                        number + 1
                    ));
                } else if matching * 100 < total * FILL_COVERAGE_PERCENT {
                    findings.push(format!(
                        "page {page_number} area {} {area:?}: {matching} of {total} pixels \
                         render in the fill colour ({FILL_COVERAGE_PERCENT}% required)",
                        number + 1
                    ));
                }
            }
        }
        let render = RedactionCheck::of(findings, not_run);
        Ok(RedactionVerification::of(
            extraction, raw_bytes, render, coverage,
        ))
    }
}

/// Whether `inner` lies wholly inside `outer`, to a hundredth of a point.
fn contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    const SLACK: f32 = 0.01;
    inner[0] >= outer[0] - SLACK
        && inner[1] >= outer[1] - SLACK
        && inner[2] <= outer[2] + SLACK
        && inner[3] <= outer[3] + SLACK
}

fn rect_of(quad: PdfQuadPoints) -> [f32; 4] {
    let rect = quad.to_rect();
    [
        rect.left().value,
        rect.bottom().value,
        rect.right().value,
        rect.top().value,
    ]
}

/// Classify every object and annotation meeting `op`'s areas. Refuses,
/// naming each, every object the policies do not remove, every form
/// XObject crossing an edge, every widget meeting an area and every reply
/// to an annotation it would remove. Reads only.
fn plan_redaction(
    document: &PdfiumDocument<'_>,
    op: &RedactOp,
    hooks: &dyn PdfHooks,
) -> Result<RedactPlan, PdfError> {
    let mut plan = RedactPlan {
        pages: BTreeMap::new(),
        removed: Vec::new(),
        images: Vec::new(),
        glyphs: FontGlyphs::new(),
    };
    for area in &op.areas {
        plan.pages
            .entry(area.page)
            .or_default()
            .areas
            .push(area.rect);
    }
    let mut refusals = Vec::new();
    for (&page_number, page_plan) in plan.pages.iter_mut() {
        crate::hooks::check_cancelled(hooks)?;
        let page = pdfium::page_at(document, page_number as usize)?;
        let text = page.text().map_err(|error| {
            PdfError::backend(format!(
                "Could not read the text of page {page_number}: {error}"
            ))
        })?;
        let areas = page_plan.areas.clone();
        for (index, object) in page.objects().iter().enumerate() {
            let text_object = object.as_text_object();
            let Ok(object_bounds) = object.bounds().map(rect_of) else {
                // Nothing locatable; the checks see anything it draws.
                continue;
            };
            // A text object's glyphs lie within its bounds; reading them
            // walks the page's characters, so only for objects that may
            // meet an area. (One that escaped would still extract inside
            // the area, which the extraction check fails.)
            if !areas
                .iter()
                .any(|area| overlay::rects_overlap(*area, object_bounds))
            {
                continue;
            }
            let bounds = text_object
                .and_then(|text_object| pdfium::text_object_glyph_box(text_object, &text))
                .unwrap_or(object_bounds);
            if !areas
                .iter()
                .any(|area| overlay::rects_overlap(*area, bounds))
            {
                continue;
            }
            let inside = areas.iter().any(|area| contains(*area, bounds));
            let (redacted, policy) = if text_object.is_some() {
                (RedactedKind::Text, Some(op.text_policy))
            } else if object.as_image_object().is_some() {
                (RedactedKind::Image, Some(op.graphics_policy))
            } else if object.as_path_object().is_some() {
                (RedactedKind::Vector, Some(op.graphics_policy))
            } else if object.as_shading_object().is_some() {
                (RedactedKind::Shading, Some(op.graphics_policy))
            } else if object.as_x_object_form_object().is_some() {
                (RedactedKind::Form, None)
            } else {
                refusals.push(format!(
                    "page {page_number}: an object PDFium cannot classify at {bounds:?}"
                ));
                continue;
            };
            let removable = inside || policy == Some(StraddlePolicy::RemoveWholeObject);
            if !removable {
                let what = match (redacted, text_object) {
                    (RedactedKind::Text, Some(text_object)) => {
                        format!("text {:?}", text_object.text())
                    }
                    (RedactedKind::Form, _) => {
                        "a form XObject (its nested content cannot be partly removed)".to_string()
                    }
                    _ => format!("{redacted:?}").to_lowercase(),
                };
                refusals.push(format!(
                    "page {page_number}: {what} at {bounds:?} crosses an area's edge"
                ));
                continue;
            }
            let mut drawn = Drawn::default();
            collect_drawn(&object, &mut drawn, true, page_number, 0)?;
            plan.images.extend(drawn.images);
            for (font, chars) in drawn.glyphs {
                plan.glyphs.entry(font).or_default().extend(chars);
            }
            plan.removed.push(RedactedObject {
                page: page_number,
                kind: redacted,
                bounds,
                text: (!drawn.texts.is_empty()).then(|| drawn.texts.join(" ")),
                beyond_areas: !inside,
            });
            page_plan.objects.push(index);
        }
        let listing = pdfium::collect_annotations_on_page(&page, page_number as usize);
        let annotations = page.annotations();
        for info in &listing {
            if !areas
                .iter()
                .any(|area| overlay::rects_overlap(*area, info.rect))
            {
                continue;
            }
            if info.kind == AnnotationKind::Widget {
                refusals.push(format!(
                    "page {page_number}: a form widget at {:?} (flatten it first)",
                    info.rect
                ));
                continue;
            }
            // A markup annotation's pop-up goes with it.
            let popup = annotations
                .linked_annotation_index(info.index, "Popup")
                .ok()
                .flatten();
            for index in std::iter::once(info.index).chain(popup) {
                let Some(entry) = listing.iter().find(|entry| entry.index == index) else {
                    continue;
                };
                if !page_plan.annotations.insert(index) {
                    continue;
                }
                plan.removed.push(RedactedObject {
                    page: page_number,
                    kind: RedactedKind::Annotation,
                    bounds: entry.rect,
                    text: entry
                        .contents
                        .clone()
                        .filter(|contents| !contents.is_empty()),
                    beyond_areas: !areas.iter().any(|area| contains(*area, entry.rect)),
                });
            }
        }
        for info in &listing {
            if page_plan.annotations.contains(&info.index) {
                continue;
            }
            if let Ok(Some(parent)) = annotations.linked_annotation_index(info.index, "IRT") {
                if page_plan.annotations.contains(&parent) {
                    refusals.push(format!(
                        "page {page_number}: the annotation at index {} replies to one an area \
                         removes, and would keep it in the file; include its rect {:?}",
                        info.index, info.rect
                    ));
                }
            }
        }
    }
    if refusals.is_empty() {
        return Ok(plan);
    }
    let named = refusals
        .iter()
        .take(REFUSAL_NAMES)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    let more = refusals.len().saturating_sub(REFUSAL_NAMES);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    Err(PdfError::unsupported(format!(
        "redact refused: {named}{more}. Nothing was written. Widen the area to cover each \
         object whole, or pass text_policy / graphics_policy 'remove_whole_object' to remove \
         it whole (what it draws outside the area goes too, and is reported)."
    )))
}

/// Everything `object` draws that a leak check follows, into `drawn`: its
/// images, and with `with_text` its text (a form XObject's nested text, in
/// order) and the characters each embedded font drew. Reading a text
/// object's text loads its page's text layer, so image-only walks skip it.
fn collect_drawn(
    object: &PdfPageObject<'_>,
    drawn: &mut Drawn,
    with_text: bool,
    page: u32,
    depth: usize,
) -> Result<(), PdfError> {
    const MAX_FORM_DEPTH: usize = 32;
    if let Some(text) = object.as_text_object() {
        if with_text {
            let content = text.text();
            let font = text.font();
            let embedded = font.is_embedded().map_err(|error| {
                PdfError::backend(format!(
                    "Could not read whether a removed text's font on page {page} is embedded: \
                     {error}"
                ))
            })?;
            if embedded {
                drawn
                    .glyphs
                    .entry(font.name())
                    .or_default()
                    .extend(content.chars().filter(|ch| !ch.is_whitespace()));
            }
            drawn.texts.push(content);
        }
    } else if let Some(image) = object.as_image_object() {
        let stored = image.get_raw_image_data().map_err(|error| {
            PdfError::backend(format!(
                "Could not read an image's stream on page {page}: {error}"
            ))
        })?;
        let filters = image.filters();
        let flate = filters.len() == 1
            && filters
                .get(0)
                .is_ok_and(|filter| matches!(filter.name(), "FlateDecode" | "Fl"));
        drawn.images.push(DrawnImage {
            page,
            bounds: object.bounds().map(rect_of).unwrap_or([0.0; 4]),
            stored_bytes: stored.len(),
            key: image_key(&stored, flate),
        });
    } else if let Some(form) = object.as_x_object_form_object() {
        if depth >= MAX_FORM_DEPTH {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "a form XObject on page {page} nests deeper than {MAX_FORM_DEPTH} levels; \
                     its content could not all be followed"
                ),
            ));
        }
        for index in form.as_range() {
            let child = form.get(index).map_err(|error| {
                PdfError::backend(format!(
                    "Could not read object {index} of a form XObject on page {page}: {error}"
                ))
            })?;
            collect_drawn(&child, drawn, with_text, page, depth + 1)?;
        }
    }
    Ok(())
}

/// How many times the pages of `document` draw each image stream (nested
/// in form XObjects too), keyed by [`image_key`], and how many drawn images
/// did not decode, so no key stands for them. One object's images are held
/// at a time.
fn image_streams(
    document: &PdfiumDocument<'_>,
    hooks: &dyn PdfHooks,
) -> Result<(HashMap<[u8; 32], usize>, usize), PdfError> {
    let (mut counts, mut not_decodable) = (HashMap::new(), 0);
    for (index, page) in pdfium::each_page(document, hooks).enumerate() {
        let page = page?;
        for object in page.objects().iter() {
            let mut drawn = Drawn::default();
            collect_drawn(&object, &mut drawn, false, index as u32 + 1, 0)?;
            for image in drawn.images {
                match image.key {
                    Some(key) => *counts.entry(key).or_default() += 1,
                    None => not_decodable += 1,
                }
            }
        }
    }
    Ok((counts, not_decodable))
}

/// The characters the pages of `document` draw in each font `fonts` names,
/// read from each page's text layer once (a character's font is PDFium's
/// base name, subset tag kept, as a text object's is).
fn glyphs_drawn(
    document: &PdfiumDocument<'_>,
    hooks: &dyn PdfHooks,
    fonts: &FontGlyphs,
) -> Result<FontGlyphs, PdfError> {
    let mut drawn = FontGlyphs::new();
    for page in pdfium::each_page(document, hooks) {
        let page = page?;
        let Ok(text) = page.text() else {
            continue;
        };
        for character in text.chars().iter() {
            let Some(ch) = character.unicode_char() else {
                continue;
            };
            if ch.is_whitespace() {
                continue;
            }
            let font = character.font_name();
            if fonts.contains_key(&font) {
                drawn.entry(font).or_default().insert(ch);
            }
        }
    }
    Ok(drawn)
}

/// What the output shows as text, normalized: every page's text and every
/// annotation's contents and author.
fn shown_text(output: &PdfDocument) -> Result<Vec<String>, PdfError> {
    let mut shown = vec![normalize(&output.plain_text()?)];
    for annotation in output.annotations()? {
        shown.extend(annotation.contents.as_deref().map(normalize));
        shown.extend(annotation.author.as_deref().map(normalize));
    }
    Ok(shown)
}

/// The catalog entries a key names in the source's bytes, which the
/// rebuild drops unless the output names them too.
const CATALOG_NAMES: &[(&[u8], &str)] = &[
    (b"/Metadata", "XMP metadata"),
    (b"/JavaScript", "JavaScript"),
    (b"/OpenAction", "the open action"),
    (b"/AcroForm", "the AcroForm"),
    (b"/PageLabels", "page labels"),
    (b"/StructTreeRoot", "the structure tree (tags)"),
    (b"/OCProperties", "optional content (layers)"),
    (b"/Dests", "named destinations"),
    (b"/EmbeddedFiles", "embedded files"),
];

/// What the rebuild dropped, measured: outline entries, `/Info` entries
/// the output no longer carries, and each catalog name in
/// [`CATALOG_NAMES`] the source's bytes carry and the output's lack.
fn dropped_by_rebuild(
    source: &PdfDocument,
    output: &PdfDocument,
    source_scan: &ByteScan,
    output_scan: &ByteScan,
) -> Vec<String> {
    let mut dropped = Vec::new();
    let outline = source.outline(OUTLINE_COUNT_CAP);
    let kept = output.outline(OUTLINE_COUNT_CAP).items.len();
    if outline.items.len() > kept {
        dropped.push(format!(
            "the outline ({}{} entries)",
            outline.items.len(),
            if outline.truncated { " or more" } else { "" }
        ));
    }
    let (before, after) = (source.metadata(), output.metadata());
    let info: Vec<&str> = [
        ("title", &before.title, &after.title),
        ("author", &before.author, &after.author),
        ("subject", &before.subject, &after.subject),
        ("keywords", &before.keywords, &after.keywords),
        ("creator", &before.creator, &after.creator),
        ("producer", &before.producer, &after.producer),
        ("creation date", &before.creation_date, &after.creation_date),
        (
            "modification date",
            &before.modification_date,
            &after.modification_date,
        ),
    ]
    .into_iter()
    .filter(|(_, was, is)| was.as_deref().is_some_and(|value| !value.is_empty()) && was != is)
    .map(|(name, _, _)| name)
    .collect();
    if !info.is_empty() {
        dropped.push(format!("/Info {}", info.join(", ")));
    }
    for (name, label) in CATALOG_NAMES {
        if source_scan.has_name(name) && !output_scan.has_name(name) {
            dropped.push((*label).to_string());
        }
    }
    dropped
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::leak_scan::occurrences;
    use super::*;
    use crate::testing::{assemble_pdf, pdfium_or_skip, refusal_or_skip, stream};
    use crate::{PdfOperation, PdfOperationOutcome, PdfTransaction};

    pub(crate) const SECRET: &str = "431-78-2290";

    /// Bytes of a 4 x 4 RGB image, as the fixture's ASCIIHex stream stores
    /// them: distinctive, so a search for them finds only them.
    fn image_hex() -> String {
        (0..48)
            .map(|i| [0xAB, 0xCD, 0xEF, 0x12, 0x34, 0x56, 0x78, 0x9A][i % 8])
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>()
            + ">"
    }

    /// What the one-page Helvetica/WinAnsi letter carries besides its text.
    #[derive(Default)]
    pub(crate) struct Letter {
        /// `/Info /Title`, an XMP stream and an outline entry naming the
        /// secret.
        pub(crate) metadata: bool,
        /// A sticky note at [80 560 100 580] whose contents name the secret.
        pub(crate) note: bool,
        /// The note also carries an application's private stream holding
        /// `PRIVATE-SNAPSHOT SSN 431-78-2290` as plain bytes, not a string.
        pub(crate) note_private_data: bool,
        /// A text widget at [80 520 200 540] with no AcroForm behind it.
        pub(crate) widget: bool,
        /// Page entries PDFium's page import copies unchanged: `/PieceInfo`
        /// (a private stream holding the secret as plain bytes), `/Thumb`
        /// (an unfiltered thumbnail), `/AA` (a JavaScript open action naming
        /// the secret) and the page's own `/Metadata`.
        pub(crate) page_private_data: bool,
        /// The image stream is stored unfiltered, which PDFium Flate-encodes
        /// when it saves.
        pub(crate) unfiltered_image: bool,
        /// The image stays in the page's `/Resources` but is not drawn; the
        /// page fills the image redaction's area black instead.
        pub(crate) undrawn_image: bool,
        /// A second content stream, ASCII85-encoded, draws `Footer line` at
        /// (72, 300).
        pub(crate) ascii85_footer: bool,
    }

    /// The stored bytes of the unfiltered image variant (4 x 4 RGB).
    const UNFILTERED_IMAGE: &str = "GlassProbeImage!GlassProbeImage!GlassProbeImage!";

    /// One Letter page in Helvetica/WinAnsi: `Account holder: Jane Example`
    /// at (72, 700), `SSN 431-78-2290` on its own line (its own text
    /// object) at (72, 670), `Keep this line` at (72, 640), a 4 x 4 image
    /// drawn at [300 600 340 640], and a form XObject drawing `Nested
    /// secret` at [400 500 520 520].
    pub(crate) fn letter(extras: &Letter) -> Vec<u8> {
        // Objects 1-13 are fixed; the extras follow from 14 in this order.
        let mut extra_objects: Vec<String> = Vec::new();
        let mut add = |body: String| {
            extra_objects.push(body);
            format!("{} 0 R", 13 + extra_objects.len())
        };
        let mut page_entries = String::new();
        if extras.page_private_data {
            let private = add(stream(&format!("PRIVATE-SNAPSHOT SSN {SECRET}")));
            let thumb = add(format!(
                "<< /Width 4 /Height 4 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 48 \
                 >>\nstream\n{}\nendstream",
                "0123456789AB".repeat(4)
            ));
            let script = add(stream(&format!("app.alert('SSN {SECRET}');")));
            let xmp = format!("<x:xmpmeta><dc:title>Page {SECRET}</dc:title></x:xmpmeta>");
            let metadata = add(format!(
                "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream",
                xmp.len()
            ));
            page_entries = format!(
                " /PieceInfo << /GlassProbe << /LastModified (D:20260930) /Private {private} >> \
                 >> /Thumb {thumb} /AA << /O << /S /JavaScript /JS {script} >> >> /Metadata \
                 {metadata}"
            );
        }
        let note_private = if extras.note_private_data {
            format!(
                " /GlassPrivate {}",
                add(stream(&format!("PRIVATE-SNAPSHOT SSN {SECRET}")))
            )
        } else {
            String::new()
        };
        let contents = if extras.ascii85_footer {
            let footer = r"6<#'\87cU\+>GVo<+[731*AA,0Ha>*+=K]tDffQ2+Dbb0ALSa$C*5rE~>";
            let footer = add(format!(
                "<< /Filter /ASCII85Decode /Length {} >>\nstream\n{footer}\nendstream",
                footer.len()
            ));
            format!("[4 0 R {footer}]")
        } else {
            "4 0 R".to_string()
        };
        let mut annots = Vec::new();
        if extras.note {
            annots.push("11 0 R");
        }
        if extras.widget {
            annots.push("12 0 R");
        }
        let catalog = if extras.metadata {
            "<< /Type /Catalog /Pages 2 0 R /Metadata 8 0 R /Outlines 9 0 R >>"
        } else {
            "<< /Type /Catalog /Pages 2 0 R >>"
        };
        let xmp = format!("<x:xmpmeta><dc:title>SSN {SECRET}</dc:title></x:xmpmeta>");
        let image = if extras.unfiltered_image {
            format!(
                "<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB \
                 /BitsPerComponent 8 /Length {} >>\nstream\n{UNFILTERED_IMAGE}\nendstream",
                UNFILTERED_IMAGE.len()
            )
        } else {
            format!(
                "<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB \
                 /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length {} >>\nstream\n{}\nendstream",
                image_hex().len(),
                image_hex()
            )
        };
        let draw_image = if extras.undrawn_image {
            "0 0 0 rg 290 590 60 60 re f"
        } else {
            "q 40 0 0 40 300 600 cm /Im1 Do Q"
        };
        let mut objects = vec![
            catalog.to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{}] \
                 /Contents {contents} /Resources << /Font << /Helv 5 0 R >> \
                 /XObject << /Im1 6 0 R /Fx1 7 0 R >> >>{page_entries} >>",
                annots.join(" ")
            ),
            stream(&format!(
                "BT /Helv 12 Tf 72 700 Td (Account holder: Jane Example) Tj ET \
                 BT /Helv 12 Tf 72 670 Td (SSN {SECRET}) Tj ET \
                 BT /Helv 12 Tf 72 640 Td (Keep this line) Tj ET \
                 {draw_image} q 1 0 0 1 400 500 cm /Fx1 Do Q"
            )),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_string(),
            image,
            {
                let content = "BT /Helv 10 Tf 2 6 Td (Nested secret) Tj ET";
                format!(
                    "<< /Type /XObject /Subtype /Form /BBox [0 0 120 20] /Resources << /Font \
                     << /Helv 5 0 R >> >> /Length {} >>\nstream\n{content}\nendstream",
                    content.len()
                )
            },
            format!(
                "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream",
                xmp.len()
            ),
            "<< /Type /Outlines /First 10 0 R /Last 10 0 R /Count 1 >>".to_string(),
            format!("<< /Title (Outline {SECRET}) /Parent 9 0 R /Dest [3 0 R /Fit] >>"),
            format!(
                "<< /Type /Annot /Subtype /Text /Rect [80 560 100 580] /F 4 \
                 /Contents (Note about {SECRET}) /NM (note-1){note_private} >>"
            ),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (loose) /Rect [80 520 200 540] /F 4 \
             /MK << /BC [0 0 0] >> >>"
                .to_string(),
            format!("<< /Title (SSN {SECRET}) /Author (Probe) >>"),
        ];
        objects.extend(extra_objects);
        let bytes = assemble_pdf(&objects);
        if !extras.metadata {
            return bytes;
        }
        let text = String::from_utf8(bytes).unwrap();
        text.replace("/Root 1 0 R >>", "/Root 1 0 R /Info 13 0 R >>")
            .into_bytes()
    }

    /// Around `SSN 431-78-2290`, whole.
    pub(crate) const SSN_AREA: [f32; 4] = [66.0, 662.0, 200.0, 684.0];
    /// Around `Keep this line`, whole.
    const KEEP_AREA: [f32; 4] = [66.0, 632.0, 170.0, 654.0];

    pub(crate) fn op(areas: &[[f32; 4]]) -> RedactOp {
        RedactOp {
            areas: areas
                .iter()
                .map(|rect| RedactArea {
                    page: 1,
                    rect: *rect,
                })
                .collect(),
            fill: [0, 0, 0],
            text_policy: StraddlePolicy::Refuse,
            graphics_policy: StraddlePolicy::Refuse,
        }
    }

    fn open(bytes: Vec<u8>) -> Option<PdfDocument> {
        pdfium_or_skip(PdfDocument::open(bytes), "open")
    }

    /// `needle` in `bytes` or in any stream of it inflated, as Latin-1,
    /// upper- and lower-case hex and UTF-16BE: an independent search, not
    /// the check's own scanner.
    pub(crate) fn anywhere(bytes: &[u8], needle: &str) -> bool {
        use std::io::Read;
        let mut chunks = vec![bytes.to_vec()];
        let mut at = 0;
        while let Some(found) = bytes[at..].windows(6).position(|w| w == b"stream") {
            let start = at + found + 6;
            let Some(end) = bytes[start..].windows(9).position(|w| w == b"endstream") else {
                break;
            };
            let data = bytes[start..start + end].trim_ascii_start();
            let mut inflated = Vec::new();
            if flate2::read::ZlibDecoder::new(data)
                .read_to_end(&mut inflated)
                .is_ok()
            {
                chunks.push(inflated);
            }
            at = start + end + 9;
        }
        let hex: String = needle.bytes().map(|b| format!("{b:02X}")).collect();
        let utf16: Vec<u8> = needle.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let forms = [
            needle.as_bytes().to_vec(),
            hex.clone().into_bytes(),
            hex.to_lowercase().into_bytes(),
            utf16,
        ];
        chunks
            .iter()
            .any(|chunk| forms.iter().any(|form| occurrences(chunk, form) > 0))
    }

    fn passed(check: &RedactionCheck) -> bool {
        check.status == PdfVerificationStatus::Passed
    }

    /// Helvetica/WinAnsi text wholly inside an area: removed, not covered.
    /// All three checks pass, and the secret is in neither the raw bytes
    /// nor any inflated stream, as text, hex or UTF-16BE; the rest of the
    /// page stays.
    #[test]
    fn a_helvetica_secret_inside_an_area_passes_all_three_checks() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        assert!(anywhere(&source.bytes().unwrap(), SECRET));
        let (output, report) = source.redact(&op(&[SSN_AREA])).unwrap();
        let checks = &report.verification;
        assert!(checks.passed, "{checks:#?}");
        assert!(passed(&checks.extraction) && passed(&checks.raw_bytes) && passed(&checks.render));
        assert_eq!(checks.coverage.texts_searched, 1, "{checks:#?}");
        assert_eq!(checks.coverage.pages_rendered, 1);
        assert_eq!(report.removed.len(), 1, "{report:#?}");
        assert_eq!(report.removed[0].kind, RedactedKind::Text);
        assert_eq!(report.removed[0].text.as_deref(), Some("SSN 431-78-2290"));
        assert!(report.collateral_text.is_empty());
        let bytes = output.bytes().unwrap();
        assert!(
            !anywhere(&bytes, SECRET),
            "the secret survived in the bytes"
        );
        let text = output.plain_text().unwrap();
        assert!(!text.contains(SECRET), "{text}");
        for kept in [
            "Account holder: Jane Example",
            "Keep this line",
            "Nested secret",
        ] {
            assert!(text.contains(kept), "{kept} was lost: {text}");
        }
        // The source handle is untouched.
        assert!(source.plain_text().unwrap().contains(SECRET));
    }

    /// An area over part of a line's text object is refused by default,
    /// naming the object, and nothing is written; `remove_whole_object`
    /// removes the whole line and reports it as collateral, which the render
    /// check allows.
    #[test]
    fn a_straddling_text_is_refused_or_removed_whole_with_its_collateral() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let partial = [100.0, 662.0, 200.0, 684.0];
        let error = source.redact(&op(&[partial])).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("\"SSN 431-78-2290\""), "{error}");
        assert!(error.message.contains("crosses an area's edge"), "{error}");
        assert!(error.message.contains("Nothing was written"), "{error}");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("letter.pdf");
        std::fs::write(&path, source.bytes().unwrap()).unwrap();
        let output = dir.path().join("never.pdf");
        let transaction = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![PdfOperation::Redact(op(&[partial]))],
        };
        assert!(crate::test_support::files::apply(&path, &output, &transaction).is_err());
        assert!(!output.exists(), "a refused redaction writes nothing");

        let whole = RedactOp {
            text_policy: StraddlePolicy::RemoveWholeObject,
            ..op(&[partial])
        };
        let (output, report) = source.redact(&whole).unwrap();
        assert_eq!(report.collateral_text, ["SSN 431-78-2290"], "{report:#?}");
        assert!(report.removed[0].beyond_areas);
        assert!(report.verification.passed, "{:#?}", report.verification);
        assert!(!output.plain_text().unwrap().contains("SSN"));
    }

    /// An image wholly inside an area is removed and its stream leaves the
    /// file; one crossing an edge is refused under the default graphics
    /// policy and removed whole under `remove_whole_object`.
    #[test]
    fn an_image_inside_is_removed_from_the_bytes_and_a_straddling_one_is_refused() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let stored = image_hex().into_bytes();
        assert!(occurrences(&source.bytes().unwrap(), &stored) > 0);
        let (output, report) = source.redact(&op(&[[290.0, 590.0, 350.0, 650.0]])).unwrap();
        assert!(report.verification.passed, "{:#?}", report.verification);
        assert_eq!(report.removed.len(), 1);
        assert_eq!(report.removed[0].kind, RedactedKind::Image);
        assert_eq!(report.verification.coverage.images_checked, 1);
        assert_eq!(occurrences(&output.bytes().unwrap(), &stored), 0);

        let inside_the_image = [310.0, 610.0, 330.0, 630.0];
        let error = source.redact(&op(&[inside_the_image])).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("image at"), "{error}");
        let whole = RedactOp {
            graphics_policy: StraddlePolicy::RemoveWholeObject,
            ..op(&[inside_the_image])
        };
        let (output, report) = source.redact(&whole).unwrap();
        assert!(report.removed[0].beyond_areas);
        assert!(report.verification.passed, "{:#?}", report.verification);
        assert_eq!(occurrences(&output.bytes().unwrap(), &stored), 0);
    }

    /// A form XObject crossing an area's edge is refused whatever the
    /// policies say; one wholly inside is removed with everything it draws.
    #[test]
    fn a_form_xobject_crossing_an_edge_is_refused_and_one_inside_is_removed_whole() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let crossing = RedactOp {
            text_policy: StraddlePolicy::RemoveWholeObject,
            graphics_policy: StraddlePolicy::RemoveWholeObject,
            ..op(&[[390.0, 490.0, 440.0, 530.0]])
        };
        let error = source.redact(&crossing).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("form XObject"), "{error}");
        let (output, report) = source.redact(&op(&[[390.0, 490.0, 530.0, 530.0]])).unwrap();
        assert_eq!(report.removed[0].kind, RedactedKind::Form, "{report:#?}");
        assert_eq!(report.removed[0].text.as_deref(), Some("Nested secret"));
        assert!(report.verification.passed, "{:#?}", report.verification);
        assert!(!anywhere(&output.bytes().unwrap(), "Nested secret"));
    }

    /// Text drawn in the embedded Inter face (a CID font, Identity-H) is
    /// stored as glyph codes, so the raw-byte search cannot see it: the
    /// redaction removes it and extraction and render pass, but raw_bytes
    /// is incomplete, and so is the verdict. Never passed. The font, which
    /// only the removed text drew, leaves the file.
    #[test]
    fn a_secret_in_a_cid_font_leaves_the_raw_check_and_the_verdict_incomplete() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let (stamped, _) = source
            .overlay(&[OverlayOp::Text(OverlayText {
                page: 1,
                x: 72.0,
                y: 400.0,
                text: "Confidential 7731".to_string(),
                size: 12.0,
                align: OverlayAlign::Left,
            })])
            .unwrap();
        let (output, report) = stamped.redact(&op(&[[66.0, 392.0, 200.0, 416.0]])).unwrap();
        let checks = &report.verification;
        assert_eq!(
            checks.status,
            PdfVerificationStatus::Incomplete,
            "{checks:#?}"
        );
        assert!(!checks.passed);
        assert!(
            passed(&checks.extraction) && passed(&checks.render),
            "{checks:#?}"
        );
        assert_eq!(checks.raw_bytes.status, PdfVerificationStatus::Incomplete);
        assert!(
            checks.raw_bytes.not_run[0].contains("stored as font codes"),
            "{checks:#?}"
        );
        assert_eq!(checks.coverage.texts_searched, 0);
        assert!(!output.plain_text().unwrap().contains("Confidential"));
        // A font only removed text drew leaves the file with it, program
        // and ToUnicode map alike; the font check relies on this.
        let (before, after) = (stamped.bytes().unwrap(), output.bytes().unwrap());
        for name in [&b"Inter"[..], b"/FontFile2", b"/ToUnicode"] {
            assert!(occurrences(&before, name) > 0);
            assert_eq!(
                occurrences(&after, name),
                0,
                "{}",
                String::from_utf8_lossy(name)
            );
        }
    }

    /// The rebuild drops `/Info`, XMP and the outline, and says so; a
    /// title naming the secret leaves the file with them.
    #[test]
    fn metadata_naming_the_secret_is_dropped_by_the_rebuild_and_reported() {
        let Some(source) = open(letter(&Letter {
            metadata: true,
            ..Letter::default()
        })) else {
            return;
        };
        assert_eq!(source.metadata().title.as_deref(), Some("SSN 431-78-2290"));
        let (output, report) = source.redact(&op(&[SSN_AREA])).unwrap();
        assert!(report.verification.passed, "{:#?}", report.verification);
        let dropped = report.document_level_dropped.join("; ");
        for expected in [
            "the outline (1 entries)",
            "/Info title, author",
            "XMP metadata",
        ] {
            assert!(dropped.contains(expected), "{expected} not in {dropped}");
        }
        assert_ne!(output.metadata().title, source.metadata().title);
        assert!(output.outline(10).items.is_empty());
        assert!(!anywhere(&output.bytes().unwrap(), SECRET));
    }

    /// A note inside an area goes, with its contents; a widget meeting one
    /// is refused, even with no AcroForm behind it.
    #[test]
    fn a_note_inside_an_area_is_removed_and_a_widget_is_refused() {
        let Some(source) = open(letter(&Letter {
            note: true,
            widget: true,
            ..Letter::default()
        })) else {
            return;
        };
        let (output, report) = source.redact(&op(&[[70.0, 550.0, 110.0, 590.0]])).unwrap();
        assert!(report.verification.passed, "{:#?}", report.verification);
        let note = &report.removed[0];
        assert_eq!(note.kind, RedactedKind::Annotation, "{report:#?}");
        assert_eq!(note.text.as_deref(), Some("Note about 431-78-2290"));
        assert_eq!(report.verification.coverage.texts_searched, 1);
        assert_eq!(output.annotations().unwrap().len(), 1, "the widget stays");
        assert!(!anywhere(&output.bytes().unwrap(), "Note about"));
        let error = refusal_or_skip(
            source.redact(&op(&[[70.0, 510.0, 210.0, 550.0]])),
            "redact over a widget",
        )
        .unwrap();
        assert!(error.message.contains("form widget"), "{error}");
    }

    /// The render check catches collateral: an output that also removed
    /// the kept line (redacted with a second area) fails it when checked
    /// against the one-area redaction, naming the page, while extraction
    /// and raw bytes still pass; `verify_transaction` fails that output.
    #[test]
    fn an_output_that_removed_an_extra_object_fails_the_render_check() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let (extra, _) = source.redact(&op(&[SSN_AREA, KEEP_AREA])).unwrap();
        let (own, receipt) = source.redact(&op(&[SSN_AREA])).unwrap();
        assert!(receipt.verification.passed);
        let checked = source
            .recheck_redaction(&op(&[SSN_AREA]), &receipt, &extra)
            .unwrap()
            .verification;
        assert_eq!(
            checked.render.status,
            PdfVerificationStatus::Failed,
            "{checked:#?}"
        );
        assert!(
            checked.render.findings[0].contains("changed outside the areas"),
            "{checked:#?}"
        );
        assert!(
            passed(&checked.extraction) && passed(&checked.raw_bytes),
            "{checked:#?}"
        );
        assert_eq!(checked.status, PdfVerificationStatus::Failed);

        let transaction = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![PdfOperation::Redact(op(&[SSN_AREA]))],
        };
        let base = source.bytes().unwrap();
        let report =
            crate::verify_transaction(&base, &transaction, &extra.bytes().unwrap()).unwrap();
        assert_eq!(report.supplied_output_status, PdfVerificationStatus::Failed);
        assert!(
            report
                .differences
                .iter()
                .any(|difference| difference.contains("render: page 1")),
            "{report:#?}"
        );
        let clean = crate::verify_transaction(&base, &transaction, &own.bytes().unwrap()).unwrap();
        assert_eq!(clean.status, PdfVerificationStatus::Passed, "{clean:#?}");
    }

    /// Each check fails on an output that kept what it looks for: the
    /// source itself, checked as the SSN redaction's output, still extracts
    /// the secret inside the area and draws no fill there; an output that
    /// kept the image (only the SSN redacted), checked as the image's
    /// redaction, still draws the image's stream, named.
    #[test]
    fn an_output_that_kept_the_text_or_the_image_fails_the_checks_that_see_it() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let (_, receipt) = source.redact(&op(&[SSN_AREA])).unwrap();
        let unredacted = source
            .recheck_redaction(&op(&[SSN_AREA]), &receipt, &source)
            .unwrap()
            .verification;
        assert_eq!(unredacted.extraction.status, PdfVerificationStatus::Failed);
        assert!(
            unredacted.extraction.findings[0].contains("431-78-2290"),
            "{unredacted:#?}"
        );
        assert_eq!(unredacted.render.status, PdfVerificationStatus::Failed);
        assert!(
            unredacted.render.findings[0].contains("fill colour"),
            "{unredacted:#?}"
        );

        let image_area = [290.0, 590.0, 350.0, 650.0];
        let (kept_image, _) = source.redact(&op(&[SSN_AREA])).unwrap();
        let (_, receipt) = source.redact(&op(&[image_area])).unwrap();
        let checked = source
            .recheck_redaction(&op(&[image_area]), &receipt, &kept_image)
            .unwrap()
            .verification;
        assert_eq!(
            checked.raw_bytes.status,
            PdfVerificationStatus::Failed,
            "{checked:#?}"
        );
        assert!(
            checked.raw_bytes.findings[0].contains("image removed from page 1 at")
                && checked.raw_bytes.findings[0].contains("is still drawn"),
            "{checked:#?}"
        );
        assert!(!checked.passed);
    }

    /// The extraction check's two halves each catch what the other cannot:
    /// text drawn inside an area after the fact (the removed text's count is
    /// right) and the removed text drawn again elsewhere (nothing is inside
    /// the area).
    #[test]
    fn extraction_catches_text_inside_an_area_and_removed_text_elsewhere() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let (redacted, receipt) = source.redact(&op(&[SSN_AREA])).unwrap();
        let drawn = |text: &str, y: f32| {
            redacted
                .overlay(&[OverlayOp::Text(OverlayText {
                    page: 1,
                    x: 72.0,
                    y,
                    text: text.to_string(),
                    size: 12.0,
                    align: OverlayAlign::Left,
                })])
                .unwrap()
                .0
        };
        let checked = |output: &PdfDocument| {
            source
                .recheck_redaction(&op(&[SSN_AREA]), &receipt, output)
                .unwrap()
                .verification
                .extraction
        };
        let inside = checked(&drawn("Inserted", 670.0));
        assert_eq!(inside.status, PdfVerificationStatus::Failed);
        assert!(
            inside
                .findings
                .iter()
                .any(|found| found.contains("\"Inserted\" still extracts inside area 1")),
            "{inside:#?}"
        );
        let elsewhere = checked(&drawn("SSN 431-78-2290", 300.0));
        assert_eq!(elsewhere.status, PdfVerificationStatus::Failed);
        assert_eq!(
            elsewhere.findings,
            ["page 1: removed text \"SSN 431-78-2290\" still extracts 1 time(s); at most 0 expected"],
            "{elsewhere:#?}"
        );
    }

    /// A redaction refuses form fields, naming the remedy; a flatten before
    /// it in the same transaction clears the way.
    #[test]
    fn form_fields_are_refused_until_a_flatten_bakes_them_in() {
        let Some(form) = open(crate::testing::representative_document()) else {
            return;
        };
        let crate::PdfOperation::Redact(redact) =
            crate::testing::representative_edit(crate::PdfOperationKind::Redact)
        else {
            unreachable!()
        };
        let error = form.redact(&redact).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(error.message.contains("Flatten first"), "{error}");
        let (output, receipt) = form
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![
                    PdfOperation::Flatten { pages: None },
                    PdfOperation::Redact(redact),
                ],
            })
            .unwrap();
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert!(!output.plain_text().unwrap().contains("Name:"));
    }

    /// Redact must be a transaction's last edit, so its checks describe the
    /// output: an edit after it is refused before anything is written.
    #[test]
    fn an_edit_after_a_redaction_is_refused() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let error = source
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![
                    PdfOperation::Redact(op(&[SSN_AREA])),
                    PdfOperation::Rotate {
                        degrees: 90,
                        pages: None,
                    },
                ],
            })
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("the last edit"), "{error}");
        let (_, receipt) = source
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![PdfOperation::Redact(op(&[SSN_AREA]))],
            })
            .unwrap();
        let PdfOperationOutcome::Redact(report) = &receipt.steps[0] else {
            panic!("a redact step");
        };
        assert!(report.verification.passed);
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(receipt.preservation.untouched_pages, Vec::<u32>::new());
    }

    /// A page carrying entries the rebuild would copy unchanged (private
    /// application data holding the secret, a thumbnail, a JavaScript
    /// action, its own XMP) is refused, naming each, and nothing is
    /// written; an output that kept them fails the raw-byte check, named.
    #[test]
    fn page_entries_the_rebuild_would_copy_are_refused_and_fail_the_raw_check() {
        let Some(source) = open(letter(&Letter {
            page_private_data: true,
            ..Letter::default()
        })) else {
            return;
        };
        let error = source.redact(&op(&[SSN_AREA])).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        for named in [
            "/AA, /Metadata, /PieceInfo, /Thumb",
            "cannot remove one",
            "Nothing was written",
        ] {
            assert!(error.message.contains(named), "{named}: {error}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.pdf");
        std::fs::write(&path, source.bytes().unwrap()).unwrap();
        let output = dir.path().join("never.pdf");
        let transaction = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![PdfOperation::Redact(op(&[SSN_AREA]))],
        };
        assert!(crate::test_support::files::apply(&path, &output, &transaction).is_err());
        assert!(!output.exists(), "a refused redaction writes nothing");

        let Some(plain) = open(letter(&Letter::default())) else {
            return;
        };
        let (_, receipt) = plain.redact(&op(&[SSN_AREA])).unwrap();
        let checked = source
            .recheck_redaction(&op(&[SSN_AREA]), &receipt, &source)
            .unwrap()
            .verification;
        assert_eq!(checked.raw_bytes.status, PdfVerificationStatus::Failed);
        assert!(
            checked.raw_bytes.findings[0].starts_with(
                "a page dictionary of the output keeps /AA, /Metadata, /PieceInfo, /Thumb,"
            ),
            "{checked:#?}"
        );
    }

    /// An application's private copy of the removed text, kept as plain
    /// bytes in a stream an annotation outside the area reaches, is no
    /// string token: only the plain-byte count sees it, and it fails the
    /// raw-byte check while extraction and render pass.
    #[test]
    fn a_private_plain_copy_of_the_removed_text_fails_the_raw_check() {
        let Some(source) = open(letter(&Letter {
            note: true,
            note_private_data: true,
            ..Letter::default()
        })) else {
            return;
        };
        let (output, report) = source.redact(&op(&[SSN_AREA])).unwrap();
        let checks = &report.verification;
        assert_eq!(
            checks.raw_bytes.findings,
            [
                "the output's streams still hold removed text \"SSN 431-78-2290\" as plain \
                 bytes 1 time(s); its pages and annotations show it 0"
            ],
            "{checks:#?}"
        );
        assert_eq!(checks.status, PdfVerificationStatus::Failed);
        assert!(
            passed(&checks.extraction) && passed(&checks.render),
            "{checks:#?}"
        );
        assert!(anywhere(
            &output.bytes().unwrap(),
            "PRIVATE-SNAPSHOT SSN 431-78-2290"
        ));
    }

    /// PDFium Flate-encodes an image stream stored unfiltered when it saves,
    /// so a kept image's stored bytes change. The image checks key streams
    /// by their decoded data: redacting the image passes, and an output that
    /// kept (and still draws) it fails, named.
    #[test]
    fn an_unfiltered_image_kept_through_the_save_still_fails_the_image_check() {
        let Some(source) = open(letter(&Letter {
            unfiltered_image: true,
            ..Letter::default()
        })) else {
            return;
        };
        let image_area = [290.0, 590.0, 350.0, 650.0];
        let (kept_image, _) = source.redact(&op(&[SSN_AREA])).unwrap();
        let kept_bytes = kept_image.bytes().unwrap();
        assert_eq!(
            occurrences(&kept_bytes, UNFILTERED_IMAGE.as_bytes()),
            0,
            "the premise: the save re-encoded the image"
        );
        assert!(anywhere(&kept_bytes, UNFILTERED_IMAGE));

        let (removed, receipt) = source.redact(&op(&[image_area])).unwrap();
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert_eq!(receipt.verification.coverage.images_checked, 1);
        assert!(!anywhere(&removed.bytes().unwrap(), UNFILTERED_IMAGE));
        let checked = source
            .recheck_redaction(&op(&[image_area]), &receipt, &kept_image)
            .unwrap()
            .verification;
        assert_eq!(
            checked.raw_bytes.status,
            PdfVerificationStatus::Failed,
            "{checked:#?}"
        );
        assert!(
            checked.raw_bytes.findings[0].contains("is still drawn"),
            "{checked:#?}"
        );
    }

    /// An output that keeps a removed image's stream in the file without
    /// drawing it (an unused `/Resources` entry) fails the raw-byte check,
    /// named; extraction and render cannot see it.
    #[test]
    fn a_removed_image_left_in_the_file_undrawn_fails_the_raw_check() {
        let (Some(source), Some(undrawn)) = (
            open(letter(&Letter::default())),
            open(letter(&Letter {
                undrawn_image: true,
                ..Letter::default()
            })),
        ) else {
            return;
        };
        let image_area = [290.0, 590.0, 350.0, 650.0];
        let (_, receipt) = source.redact(&op(&[image_area])).unwrap();
        let checked = source
            .recheck_redaction(&op(&[image_area]), &receipt, &undrawn)
            .unwrap()
            .verification;
        assert_eq!(checked.raw_bytes.findings.len(), 1, "{checked:#?}");
        assert!(
            checked.raw_bytes.findings[0].contains("is still in the file"),
            "{checked:#?}"
        );
        assert!(
            passed(&checked.extraction) && passed(&checked.render),
            "{checked:#?}"
        );
    }

    /// A content stream the scan cannot decode (ASCII85 here) could hold
    /// the removed text, so the raw-byte check and the verdict are
    /// incomplete, never passed.
    #[test]
    fn an_output_stream_that_does_not_decode_leaves_the_verdict_incomplete() {
        let Some(source) = open(letter(&Letter {
            ascii85_footer: true,
            ..Letter::default()
        })) else {
            return;
        };
        assert!(source.plain_text().unwrap().contains("Footer line"));
        let (output, report) = source.redact(&op(&[SSN_AREA])).unwrap();
        assert!(output.plain_text().unwrap().contains("Footer line"));
        let checks = &report.verification;
        assert_eq!(checks.coverage.streams_not_decodable, 1, "{checks:#?}");
        assert_eq!(checks.raw_bytes.status, PdfVerificationStatus::Incomplete);
        assert!(
            checks.raw_bytes.not_run[0].contains("did not decode"),
            "{checks:#?}"
        );
        assert!(
            passed(&checks.extraction) && passed(&checks.render),
            "{checks:#?}"
        );
        assert_eq!(checks.status, PdfVerificationStatus::Incomplete);
        assert!(!checks.passed);
    }

    /// An embedded font that drew the removed text and still draws kept
    /// text keeps its whole program and ToUnicode map: the characters only
    /// the removed text drew are named and leave raw_bytes incomplete; when
    /// the kept text draws every one of them, nothing is flagged.
    #[test]
    fn a_font_shared_with_kept_text_names_the_glyphs_only_removed_text_drew() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let line = |text: &str, y: f32| {
            OverlayOp::Text(OverlayText {
                page: 1,
                x: 72.0,
                y,
                text: text.to_string(),
                size: 12.0,
                align: OverlayAlign::Left,
            })
        };
        let area = [66.0, 392.0, 200.0, 416.0];
        let redacted_beside = |kept: &str| {
            let (stamped, _) = source
                .overlay(&[line("Confidential 7731", 400.0), line(kept, 300.0)])
                .unwrap();
            stamped.redact(&op(&[area])).unwrap().1.verification
        };
        let checks = redacted_beside("Keep 17");
        let fonts = &checks.coverage.fonts_keeping_removed_glyphs;
        assert_eq!(fonts.len(), 1, "{checks:#?}");
        assert!(fonts[0].contains("Inter"), "{checks:#?}");
        let entry = checks
            .raw_bytes
            .not_run
            .iter()
            .find(|why| why.contains("may keep"))
            .unwrap_or_else(|| panic!("no font entry: {checks:#?}"));
        assert!(entry.contains("\"3Cadfilnot\""), "{entry}");
        assert!(!checks.passed);

        let checks = redacted_beside("Confidential 7731 again");
        assert!(
            checks.coverage.fonts_keeping_removed_glyphs.is_empty(),
            "{checks:#?}"
        );
        assert!(
            !checks
                .raw_bytes
                .not_run
                .iter()
                .any(|why| why.contains("may keep")),
            "{checks:#?}"
        );
    }

    /// More areas than `limits.max_redact_areas` are refused, named, before
    /// anything is planned.
    #[test]
    fn more_areas_than_the_limit_are_refused() {
        let Some(source) = open(letter(&Letter::default())) else {
            return;
        };
        let areas = vec![SSN_AREA; PdfLimits::CURRENT.max_redact_areas + 1];
        let error = source.redact(&op(&areas)).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.contains("limits.max_redact_areas"), "{error}");
    }

    /// The fold, over every combination of the three checks: `passed` only
    /// when all three passed, `failed` when any failed, otherwise
    /// `incomplete`; and the transaction summary folds a redaction step to
    /// the same verdict.
    #[test]
    fn the_verdict_passes_only_when_all_three_checks_pass() {
        use PdfVerificationStatus::{Failed, Incomplete, Passed};
        let check = |status| match status {
            Passed => RedactionCheck::of(Vec::new(), Vec::new()),
            Incomplete => RedactionCheck::of(Vec::new(), vec!["could not run".to_string()]),
            Failed => RedactionCheck::of(vec!["left behind".to_string()], Vec::new()),
        };
        let coverage = RedactionCoverage {
            pages_rendered: 1,
            streams_searched: 1,
            streams_not_decodable: 0,
            texts_searched: 1,
            images_checked: 0,
            images_shown_elsewhere: 0,
            fonts_keeping_removed_glyphs: Vec::new(),
        };
        let mut seen = 0;
        for extraction in [Passed, Incomplete, Failed] {
            for raw_bytes in [Passed, Incomplete, Failed] {
                for render in [Passed, Incomplete, Failed] {
                    let statuses = [extraction, raw_bytes, render];
                    let expected = if statuses.contains(&Failed) {
                        Failed
                    } else if statuses.contains(&Incomplete) {
                        Incomplete
                    } else {
                        Passed
                    };
                    let verification = RedactionVerification::of(
                        check(extraction),
                        check(raw_bytes),
                        check(render),
                        coverage.clone(),
                    );
                    assert_eq!(verification.status, expected, "{statuses:?}");
                    assert_eq!(verification.passed, expected == Passed, "{statuses:?}");
                    let step = PdfOperationOutcome::Redact(Box::new(RedactReport {
                        source_revision: PdfRevision::of(b"a"),
                        output_revision: PdfRevision::of(b"b"),
                        page_count: 1,
                        areas: Vec::new(),
                        removed: Vec::new(),
                        collateral_text: Vec::new(),
                        document_level_dropped: Vec::new(),
                        verification,
                        note: "",
                    }));
                    let summary = crate::transaction::summarize(
                        &[step],
                        &crate::PdfPreservationReport::unchanged(),
                    );
                    assert_eq!(summary.status, expected, "{statuses:?}: {summary:?}");
                    assert_eq!(summary.passed, expected == Passed);
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 27);
    }
}
