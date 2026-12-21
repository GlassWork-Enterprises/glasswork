use super::*;

// ---------------------------------------------------------------------------
// Overlay
// ---------------------------------------------------------------------------

/// Horizontal anchoring of overlaid text relative to its `x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OverlayAlign {
    /// `x` is the left edge (default).
    #[default]
    Left,
    /// `x` is the horizontal centre — for a value centred in a box.
    Center,
    /// `x` is the right edge — for a number in a numeric column.
    Right,
}

/// Text placed at a point on a page. Coordinates are PDF points with the
/// origin at the page's bottom-left corner — the same space `page_content`
/// reports text spans in, so a caller can read a label's box and write to
/// the right of it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct OverlayText {
    /// 1-based page number.
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    pub x: f32,
    /// Baseline of the text.
    pub y: f32,
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub text: String,
    #[serde(default = "default_font_size")]
    pub size: f32,
    #[serde(default)]
    pub align: OverlayAlign,
}

pub(super) fn default_font_size() -> f32 {
    10.0
}

/// A stroked (and optionally filled) rectangle: rules and visual coverings.
/// This never removes or redacts underlying content. `rect` is
/// `[left, bottom, right, top]` in PDF points.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Visual drawing only: underlying text, images and signatures remain; this \
                       is NOT redaction. rect is [left, bottom, right, top] in PDF points, origin \
                       bottom-left. White cover example: {kind:'rect', page:1, \
                       rect:[72,100,200,120], stroke_width:0, fill:true, color:[255,255,255]}."
    )
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct OverlayRect {
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    pub rect: [f32; 4],
    #[serde(default = "default_stroke_width")]
    #[cfg_attr(feature = "schema", schemars(range(min = 0)))]
    pub stroke_width: f32,
    /// Fill the rectangle with `color`: a boolean, never a color string.
    #[serde(default)]
    pub fill: bool,
    /// RGB used for the stroke and, when enabled, the fill. Defaults to
    /// black; white is `[255, 255, 255]`.
    #[serde(default)]
    pub color: [u8; 3],
}

fn default_stroke_width() -> f32 {
    0.75
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
// `deny_unknown_fields` here too, though each variant's struct already
// refuses: schemars drops a newtype variant's own `additionalProperties`
// when it merges the tag in, and this puts it back in the schema.
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OverlayOp {
    Text(OverlayText),
    Rect(OverlayRect),
}

/// Existing page text that an overlay landed on. Reported, never hidden:
/// a stamp over a printed value may be intended, but an account number
/// written across a label is the failure this exists to expose.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OverlayCollision {
    pub text: String,
    /// `[left, bottom, right, top]` of the existing span.
    pub bbox: [f32; 4],
}

/// Where one overlaid string actually landed, measured from the page object
/// after placement rather than inferred from the request.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OverlayPlacement {
    pub page: u32,
    pub text: String,
    /// `[left, bottom, right, top]` of the placed glyphs.
    pub bounds: [f32; 4],
    pub collisions: Vec<OverlayCollision>,
    /// Whether this text's own ink shows in the saved page: its pixels
    /// inside `bounds` changed colour (the annotation check) against a
    /// render of the same call without this text, so a box drawn under it
    /// or over it in the same call counts. False for text that lands
    /// invisibly, such as on a black box or under an opaque rect; `None`
    /// when nothing could be compared: bounds off the page, or a page past
    /// the verification render budget (`limits.max_render_pixels`).
    pub visible_in_render: Option<bool>,
}

/// What an overlay proved about its own output.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OverlayReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub page_count: u32,
    pub operations: usize,
    /// Every overlaid string that pdfium extracted back from the saved page.
    pub texts_extracted: usize,
    /// Overlaid strings the saved page did NOT yield on extraction. Non-empty
    /// means the output is wrong; the call still returns it so the caller can
    /// inspect, but must not describe it as verified.
    pub texts_missing: Vec<String>,
    /// Measured bounds and any existing text each string overlaps.
    pub placements: Vec<OverlayPlacement>,
    /// Total overlaps across all placements — zero is the number a caller
    /// wants unless a stamp over content was the intent.
    pub collision_count: usize,
    pub font: &'static str,
    /// Drawing never removes underlying text or images. Signed inputs are refused.
    pub content_removal_performed: bool,
    /// What was measured: text extraction, and each text's pixels against
    /// a render without it (`visible_in_render`). Rectangles and page
    /// layout are not.
    pub visual_verification: &'static str,
}

impl PdfDocument {
    /// Draw text and rectangles onto retained pages, returning the new
    /// document and what was verified in it. `self` is untouched.
    pub fn overlay(&self, ops: &[OverlayOp]) -> Result<(PdfDocument, OverlayReport), PdfError> {
        if ops.is_empty() {
            return Err(PdfError::invalid("overlay needs at least one operation"));
        }
        let _pdfium_guard = backend::operation_guard();
        self.ensure_permitted("overlay", PdfWritePermission::ModifyContents)?;
        for op in ops {
            if let OverlayOp::Text(text) = op {
                let what = format!("overlay text on page {}", text.page);
                refuse_long_drawn_text(&what, &text.text)?;
                refuse_missing_glyphs(&what, &text.text)?;
            }
        }
        let mut scratch = self.scratch()?;
        let page_count = scratch.pages().len();
        for op in ops {
            let page_number = match op {
                OverlayOp::Text(text) => text.page,
                OverlayOp::Rect(rect) => rect.page,
            };
            page_index(page_number, page_count)?;
        }
        let mut placements = apply_overlay(&mut scratch, ops, page_count)?;
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        drop(scratch);
        self.measure_placements(ops, &output, &mut placements, None)?;

        // Verify on the saved bytes, not on the in-memory scratch.
        let (texts_extracted, texts_missing) = extracted_texts(ops, &output, None)?;
        let collision_count = placements
            .iter()
            .map(|placement| placement.collisions.len())
            .sum();
        let report = OverlayReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            page_count: page_count as u32,
            operations: ops.len(),
            texts_extracted,
            texts_missing,
            placements,
            collision_count,
            font: "Inter (embedded)",
            content_removal_performed: false,
            visual_verification: "text_measured_rects_not_measured",
        };
        Ok((output, report))
    }
}

/// How many of `ops`' texts `output`'s text layer yields, and the ones it
/// does not. Caller holds the PDFium guard.
fn extracted_texts(
    ops: &[OverlayOp],
    output: &PdfDocument,
    page_map: Option<&[Option<u32>]>,
) -> Result<(usize, Vec<String>), PdfError> {
    let page_count = output.inner().pages().len();
    let mut texts_extracted = 0usize;
    let mut texts_missing = Vec::new();
    for op in ops {
        if let OverlayOp::Text(text) = op {
            let Some(page) = output_page(text.page, page_map) else {
                // A later transaction step intentionally removed this page.
                continue;
            };
            let index = page_index(page, page_count)?;
            let extracted = page_text(output.inner(), index)?;
            if normalize(&extracted).contains(&normalize(&text.text)) {
                texts_extracted += 1;
            } else {
                texts_missing.push(text.text.clone());
            }
        }
    }
    Ok((texts_extracted, texts_missing))
}

impl PdfDocument {
    /// `overlay`'s checks on `output`, a document that claims to be this one
    /// with `ops` applied: `report` (what `overlay` returned for the same
    /// ops) with text extraction and each placement's visibility measured
    /// in `output` instead, against the same baselines.
    pub(crate) fn recheck_overlay(
        &self,
        ops: &[OverlayOp],
        report: &OverlayReport,
        output: &PdfDocument,
        page_map: Option<&[Option<u32>]>,
    ) -> Result<OverlayReport, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let mut placements = report.placements.clone();
        for placement in &mut placements {
            placement.visible_in_render = None;
        }
        self.measure_placements(ops, output, &mut placements, page_map)?;
        let (texts_extracted, texts_missing) = extracted_texts(ops, output, page_map)?;
        placements.retain_mut(|placement| {
            let Some(page) = output_page(placement.page, page_map) else {
                return false;
            };
            placement.page = page;
            true
        });
        Ok(OverlayReport {
            output_revision: output.revision()?.clone(),
            texts_extracted,
            texts_missing,
            placements,
            ..report.clone()
        })
    }
}

/// A placement's page in the transaction's final output; no entry means
/// a later edit deleted it. Its baseline still addresses the original page.
fn output_page(page: u32, page_map: Option<&[Option<u32>]>) -> Option<u32> {
    match page_map {
        Some(map) => map.get(page.checked_sub(1)? as usize).copied().flatten(),
        None => Some(page),
    }
}

/// How far past its geometry another op's ink may reach a text's bounds:
/// a stroke's outer half is added separately, and anti-aliasing bleeds
/// about a pixel (half a point at the verification width).
const INK_MARGIN_POINTS: f32 = 2.0;

impl PdfDocument {
    /// Record whether each placed text shows in the saved `output`. Each
    /// text's pixels are compared against a baseline render that has every
    /// OTHER op of the call and not this text, so the difference is this
    /// text's own visible ink: a white cover it sits on stays in the
    /// baseline, and a black box drawn under or over it hides it in both.
    /// A text no other op reaches shares one baseline, the source; a text
    /// another op overlaps gets its own. Baselines are fresh parses:
    /// rendering `self` would let PDFium generate in-memory appearances for
    /// its annotations, mutating a handle the caller still holds. A page
    /// past the verification render budget leaves every placement `None`
    /// (unverified) rather than refusing a write that was already made.
    fn measure_placements(
        &self,
        ops: &[OverlayOp],
        output: &PdfDocument,
        placements: &mut [OverlayPlacement],
        page_map: Option<&[Option<u32>]>,
    ) -> Result<(), PdfError> {
        match self.visibility(ops, output, placements, page_map) {
            Ok(visible) => {
                for (placement, visible) in placements.iter_mut().zip(visible) {
                    placement.visible_in_render = visible;
                }
                Ok(())
            }
            Err(error) if error.kind == PdfErrorKind::LimitExceeded => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn visibility(
        &self,
        ops: &[OverlayOp],
        output: &PdfDocument,
        placements: &[OverlayPlacement],
        page_map: Option<&[Option<u32>]>,
    ) -> Result<Vec<Option<bool>>, PdfError> {
        let hooks = self.hooks().as_ref();
        // Each op's page and the area its ink can reach; placements are the
        // text ops in order.
        let mut placed = placements.iter();
        let reach = ops
            .iter()
            .map(|op| match op {
                OverlayOp::Text(_) => {
                    let placement = placed.next().expect("one placement per text op");
                    (placement.page, placement.bounds)
                }
                OverlayOp::Rect(rect) => (rect.page, grown(rect.rect, rect.stroke_width / 2.0)),
            })
            .collect::<Vec<_>>();
        let text_ops = ops
            .iter()
            .enumerate()
            .filter(|(_, op)| matches!(op, OverlayOp::Text(_)))
            .map(|(position, _)| position);
        let target =
            |placement: &OverlayPlacement| (placement.page as PdfPageIndex - 1, placement.bounds);
        let mut shared = Vec::with_capacity(placements.len());
        let mut own = Vec::new();
        for (placement, position) in placements.iter().zip(text_ops) {
            let overlapped = reach.iter().enumerate().any(|(other, (page, area))| {
                other != position
                    && *page == placement.page
                    && rects_overlap(grown(*area, INK_MARGIN_POINTS), placement.bounds)
            });
            if overlapped {
                own.push((shared.len(), position));
                shared.push(None);
            } else {
                shared.push(Some(target(placement)));
            }
        }
        let page_count = self.inner().pages().len();
        let mut before = crop_rects(&self.scratch()?, &shared, hooks)?;
        for (slot, position) in own {
            crate::hooks::check_cancelled(hooks)?;
            let others = ops
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != position)
                .map(|(_, op)| op.clone())
                .collect::<Vec<_>>();
            let mut baseline = self.scratch()?;
            apply_overlay(&mut baseline, &others, page_count)?;
            let crop = crop_rects(&baseline, &[Some(target(&placements[slot]))], hooks)?;
            before[slot] = crop.into_iter().next().unwrap_or_default();
        }
        let now = crop_rects(
            output.inner(),
            &placements
                .iter()
                .map(|placement| {
                    output_page(placement.page, page_map)
                        .map(|page| (page as PdfPageIndex - 1, placement.bounds))
                })
                .collect::<Vec<_>>(),
            hooks,
        )?;
        Ok(before
            .iter()
            .zip(&now)
            .map(|(before, now)| {
                (!before.is_empty() && before.len() == now.len())
                    .then(|| color_changed(before, now))
            })
            .collect())
    }
}

/// `rect` grown by `by` on every side.
fn grown(rect: [f32; 4], by: f32) -> [f32; 4] {
    [rect[0] - by, rect[1] - by, rect[2] + by, rect[3] + by]
}

fn apply_overlay(
    scratch: &mut PdfiumDocument<'static>,
    ops: &[OverlayOp],
    page_count: PdfPageIndex,
) -> Result<Vec<OverlayPlacement>, PdfError> {
    let font = scratch
        .fonts_mut()
        .load_true_type_from_bytes(OVERLAY_FONT, true)
        .map_err(|error| PdfError::backend(format!("Could not embed the overlay font: {error}")))?;

    // Existing text per page, read BEFORE anything is drawn on it, so a
    // placement is only ever compared against what the source had.
    let mut existing: BTreeMap<PdfPageIndex, Vec<super::PdfTextSpan>> = BTreeMap::new();
    let mut placements = Vec::new();

    for op in ops {
        match op {
            OverlayOp::Text(text) => {
                if text.text.trim().is_empty() {
                    return Err(PdfError::invalid("overlay text must not be empty"));
                }
                if !text.x.is_finite()
                    || !text.y.is_finite()
                    || !text.size.is_finite()
                    || text.size <= 0.0
                {
                    return Err(PdfError::invalid(
                        "overlay text coordinates must be finite and size must be positive",
                    ));
                }
                let index = page_index(text.page, page_count)?;
                let mut page = scratch.pages().get(index).map_err(|error| {
                    PdfError::backend(format!("Could not open page {}: {error}", text.page))
                })?;
                let spans = existing
                    .entry(index)
                    .or_insert_with(|| super::pdfium::page_text_spans(&page))
                    .clone();
                let bounds = place_text(scratch, &mut page, text, font)?;
                let collisions = spans
                    .iter()
                    .filter(|span| rects_overlap(bounds, span.bbox))
                    .map(|span| OverlayCollision {
                        text: span.text.clone(),
                        bbox: span.bbox,
                    })
                    .collect();
                placements.push(OverlayPlacement {
                    page: text.page,
                    text: text.text.clone(),
                    bounds,
                    collisions,
                    visible_in_render: None,
                });
            }
            OverlayOp::Rect(rect) => {
                let index = page_index(rect.page, page_count)?;
                let [left, bottom, right, top] = rect.rect;
                if !rect.rect.iter().all(|value| value.is_finite())
                    || right <= left
                    || top <= bottom
                {
                    return Err(PdfError::invalid(format!(
                        "overlay rect on page {} must be [left, bottom, right, top] with right > left and top > bottom; got {:?}",
                        rect.page, rect.rect
                    )));
                }
                let mut page = scratch.pages().get(index).map_err(|error| {
                    PdfError::backend(format!("Could not open page {}: {error}", rect.page))
                })?;
                if !rect.stroke_width.is_finite() || rect.stroke_width < 0.0 {
                    return Err(PdfError::invalid(
                        "overlay stroke_width must be finite and non-negative",
                    ));
                }
                let [red, green, blue] = rect.color;
                let color = PdfColor::new(red, green, blue, 255);
                page.objects_mut()
                    .create_path_object_rect(
                        PdfRect::new_from_values(bottom, left, top, right),
                        (rect.stroke_width > 0.0).then_some(color),
                        (rect.stroke_width > 0.0).then_some(PdfPoints::new(rect.stroke_width)),
                        rect.fill.then_some(color),
                    )
                    .map_err(|error| {
                        PdfError::backend(format!(
                            "Could not draw a rect on page {}: {error}",
                            rect.page
                        ))
                    })?;
            }
        }
    }
    Ok(placements)
}

/// Place one string and return its measured `[left, bottom, right, top]`.
///
/// Alignment is done by measurement, not estimation. The width is read from
/// a detached text object — one that is created, measured, and destroyed
/// without ever joining the page — so the real object is placed exactly
/// once at the corrected `x`. Removing and re-adding a placed object was
/// tried first and crashed inside the crate's ownership handling; a
/// detached measurement has nothing to remove. Estimating advance widths
/// from the font would be the shaper-is-not-a-layout-engine mistake the
/// slides plan records.
fn place_text(
    document: &PdfiumDocument<'_>,
    page: &mut PdfPage<'_>,
    text: &OverlayText,
    font: PdfFontToken,
) -> Result<[f32; 4], PdfError> {
    let x = match text.align {
        OverlayAlign::Left => text.x,
        OverlayAlign::Center | OverlayAlign::Right => {
            let probe =
                PdfPageTextObject::new(document, &text.text, font, PdfPoints::new(text.size))
                    .map_err(|error| {
                        PdfError::backend(format!("Could not measure text for alignment: {error}"))
                    })?;
            let rect = probe
                .bounds()
                .map_err(|error| {
                    PdfError::backend(format!("Could not measure text for alignment: {error}"))
                })?
                .to_rect();
            let width = rect.right().value - rect.left().value;
            if !width.is_finite() || width <= 0.0 {
                return Err(PdfError::unsupported(format!(
                    "Could not measure {:?} for alignment; place it left-aligned instead",
                    text.text
                )));
            }
            match text.align {
                OverlayAlign::Right => text.x - width,
                _ => text.x - width / 2.0,
            }
        }
    };
    let mut object = page
        .objects_mut()
        .create_text_object(
            PdfPoints::new(x),
            PdfPoints::new(text.y),
            &text.text,
            font,
            PdfPoints::new(text.size),
        )
        .map_err(|error| {
            PdfError::backend(format!(
                "Could not place text on page {}: {error}",
                text.page
            ))
        })?;
    object
        .set_fill_color(PdfColor::new(0, 0, 0, 255))
        .map_err(|error| PdfError::backend(format!("Could not color text: {error}")))?;
    let rect = object
        .bounds()
        .map_err(|error| PdfError::backend(format!("Could not measure placed text: {error}")))?
        .to_rect();
    Ok([
        rect.left().value,
        rect.bottom().value,
        rect.right().value,
        rect.top().value,
    ])
}

pub(super) fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    // A hair of tolerance so touching edges do not count.
    const EPS: f32 = 0.5;
    a[0] + EPS < b[2] && b[0] + EPS < a[2] && a[1] + EPS < b[3] && b[1] + EPS < a[3]
}

#[cfg(test)]
mod tests {
    use super::super::tests::{flat_fixture, pdfium_or_skip, refusal_or_skip};
    use super::*;
    // File shims over the core; a host's own adapter is tested in the host.
    use crate::test_support::files::{overlay, text_census};

    #[test]
    fn overlay_text_is_extractable_from_the_saved_page_and_leaves_the_source_alone() {
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let output = dir.path().join("flat-filled.pdf");
        let before = std::fs::read(&source).unwrap();
        let ops = vec![
            OverlayOp::Text(OverlayText {
                page: 1,
                x: 200.0,
                y: 740.0,
                text: "U22414480 — café £".to_string(),
                size: 10.0,
                align: OverlayAlign::Left,
            }),
            OverlayOp::Rect(OverlayRect {
                page: 1,
                rect: [195.0, 735.0, 320.0, 752.0],
                stroke_width: 0.5,
                fill: false,
                color: [0, 0, 0],
            }),
        ];
        let Some(report) = pdfium_or_skip(overlay(&source, &output, &ops), "overlay") else {
            return;
        };
        assert_eq!(
            std::fs::read(&source).unwrap(),
            before,
            "source bytes must be untouched"
        );
        assert_eq!(report.report.texts_extracted, 1, "{report:?}");
        assert!(report.report.texts_missing.is_empty(), "{report:?}");
        assert_eq!(report.report.operations, 2);
        assert_eq!(report.report.collision_count, 0, "{report:?}");
        let placed = &report.report.placements[0].bounds;
        assert!(
            placed[0] >= 199.0 && placed[0] <= 201.0,
            "left edge at x: {placed:?}"
        );
        assert!(
            placed[2] > placed[0] + 40.0,
            "measured width, not zero: {placed:?}"
        );
        // And the original text survived the rewrite.
        let census = text_census(&output).unwrap();
        assert!(census.chars > 20, "{census:?}");
    }

    #[test]
    fn overlay_measures_alignment_and_reports_what_it_lands_on() {
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let output = dir.path().join("aligned.pdf");
        // The fixture prints "Account Number:" at the 72pt margin. Right-align
        // a value ending at x=400, centre one at 300, and deliberately stamp
        // one string straight across the label.
        let label = {
            let Some(content) = pdfium_or_skip(
                crate::test_support::files::page_content(&source.to_string_lossy(), 1),
                "page_content",
            ) else {
                return;
            };
            content
                .text_spans
                .iter()
                .find(|span| span.text.contains("Account Number"))
                .map(|span| span.bbox)
                .unwrap()
        };
        let text = |x: f32, y: f32, value: &str, align: OverlayAlign| {
            OverlayOp::Text(OverlayText {
                page: 1,
                x,
                y,
                text: value.to_string(),
                size: 10.0,
                align,
            })
        };
        let ops = vec![
            text(400.0, label[1], "U22414480", OverlayAlign::Right),
            text(300.0, label[1], "MID", OverlayAlign::Center),
            text(
                label[0] + 5.0,
                label[1] + 1.0,
                "COLLIDES",
                OverlayAlign::Left,
            ),
        ];
        let report = overlay(&source, &output, &ops).unwrap();
        let right = &report.report.placements[0].bounds;
        assert!(
            (right[2] - 400.0).abs() < 1.5,
            "right edge should sit at 400: {right:?}"
        );
        let center = &report.report.placements[1].bounds;
        assert!(
            ((center[0] + center[2]) / 2.0 - 300.0).abs() < 1.5,
            "centre should sit at 300: {center:?}"
        );
        assert!(
            report.report.placements[0].collisions.is_empty()
                && report.report.placements[1].collisions.is_empty(),
            "{report:?}"
        );
        let hit = &report.report.placements[2];
        assert!(
            hit.collisions
                .iter()
                .any(|collision| collision.text.contains("Account Number")),
            "the stamp across the label must be reported: {report:?}"
        );
        assert_eq!(report.report.collision_count, hit.collisions.len());
        assert!(report.report.texts_missing.is_empty());
    }

    #[test]
    fn overlay_refuses_bad_pages_and_bad_rects_before_writing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let output = dir.path().join("never.pdf");
        let bad_page = vec![OverlayOp::Text(OverlayText {
            page: 9,
            x: 0.0,
            y: 0.0,
            text: "x".to_string(),
            size: 10.0,
            align: OverlayAlign::Left,
        })];
        let Some(error) = refusal_or_skip(overlay(&source, &output, &bad_page), "overlay") else {
            return;
        };
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("out of range"), "{error}");
        assert!(!output.exists());
        let bad_rect = vec![OverlayOp::Rect(OverlayRect {
            page: 1,
            rect: [10.0, 10.0, 5.0, 20.0],
            stroke_width: 1.0,
            fill: false,
            color: [0, 0, 0],
        })];
        let error = overlay(&source, &output, &bad_rect).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("right > left"), "{error}");
        assert!(!output.exists());
    }

    #[test]
    fn overlay_white_cover_renders_white_but_explicitly_retains_source_text() {
        let dir = tempfile::tempdir().unwrap();
        let source = flat_fixture(dir.path());
        let Some(document) =
            pdfium_or_skip(PdfDocument::open(std::fs::read(&source).unwrap()), "open")
        else {
            return;
        };
        let rect = |bounds, color| {
            OverlayOp::Rect(OverlayRect {
                page: 1,
                rect: bounds,
                stroke_width: 0.0,
                fill: true,
                color,
            })
        };
        let (output, report) = document
            .overlay(&[
                rect([60.0, 700.0, 200.0, 740.0], [255, 255, 255]),
                rect([200.0, 600.0, 260.0, 640.0], [0, 0, 0]),
                rect([215.0, 615.0, 245.0, 635.0], [255, 255, 255]),
            ])
            .unwrap();
        let png = output.render_page(1, 612).unwrap();
        let image = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(image.get_pixel(230, 792 - 625).0, [255, 255, 255]);
        assert_eq!(image.get_pixel(205, 792 - 625).0, [0, 0, 0]);
        assert!(output.plain_text().unwrap().contains("Account Number"));
        assert!(!report.content_removal_performed);
        assert_eq!(
            report.visual_verification,
            "text_measured_rects_not_measured"
        );
    }
}
