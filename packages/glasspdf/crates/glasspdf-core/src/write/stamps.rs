use sha2::Digest as _;

use super::pages::{optional_page_list, rotation_turns};
use super::*;

// ---------------------------------------------------------------------------
// Watermarks and image stamps
// ---------------------------------------------------------------------------
//
// Both draw page content, like an overlay: nothing is removed, and each is
// measured on the saved page. A watermark is a real text object in the
// embedded Inter face, centred on the page's visible box and turned so it
// reads at `rotation_degrees` as the page is displayed; its opacity is the
// fill alpha, which PDFium writes as an ExtGState `/ca` (measured
// 2026-09-30: a 20% grey watermark renders translucent in PDFium). The
// background layer inserts it as the page's first object, so everything
// the page already draws paints over it: text keeps its ink, and an opaque
// full-page image hides it, which the report says instead of claiming it
// was placed. An image stamp places a PNG or JPEG the host resolves by
// reference (`PdfHooks::resolve_asset`); the core never sees a path. A
// PNG's alpha becomes a soft mask; a JPEG is embedded as it came
// (`DCTDecode`), never re-encoded, unless its EXIF orientation turns or
// flips it (a phone photo usually carries one): then it is decoded, turned
// as the tag says and embedded as pixels, so it shows as the camera held
// it. Neither is a digital signature:
// GlassPDF cannot sign, and a picture of a signature proves nothing about
// who placed it.

/// Where a watermark sits relative to the page's own content.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WatermarkLayer {
    /// Drawn over everything the page draws (default).
    #[default]
    Foreground,
    /// Drawn under everything the page draws: text keeps its ink, and an
    /// opaque image or fill hides the watermark.
    Background,
}

/// Text drawn across each targeted page, centred, turned and translucent.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A text watermark, centred on each page it targets (every page when pages \
                       is absent) and turned rotation_degrees counter-clockwise as the page is \
                       displayed. It is a real, selectable text object in the embedded Inter \
                       face; background puts it under the page's content. Example: \
                       {op:'watermark', text:'DRAFT', opacity:0.2}."
    )
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct WatermarkOp {
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(inner(range(min = 1))))]
    pub pages: Option<Vec<u32>>,
    /// Font size in points.
    #[serde(default = "default_watermark_size")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 500)))]
    pub size: f32,
    /// RGB, 0-255.
    #[serde(default = "default_watermark_color")]
    pub color: [u8; 3],
    /// Fill alpha: above 0, at most 1.
    #[serde(default = "default_watermark_opacity")]
    #[cfg_attr(feature = "schema", schemars(range(min = 0.01, max = 1)))]
    pub opacity: f32,
    /// Counter-clockwise, as the page is displayed.
    #[serde(default = "default_watermark_rotation")]
    pub rotation_degrees: f32,
    #[serde(default)]
    pub layer: WatermarkLayer,
}

fn default_watermark_size() -> f32 {
    48.0
}

fn default_watermark_color() -> [u8; 3] {
    [128, 128, 128]
}

fn default_watermark_opacity() -> f32 {
    0.2
}

fn default_watermark_rotation() -> f32 {
    45.0
}

/// The largest watermark font size, in points.
const MAX_WATERMARK_SIZE: f32 = 500.0;

/// One page's watermark, measured on the saved page.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WatermarkPlacement {
    pub page: u32,
    /// `[left, bottom, right, top]` of the turned text, measured from the
    /// placed object.
    pub bounds: [f32; 4],
    /// Whether the saved page's text layer yields the watermark text once
    /// more than the source page does: a page that already says
    /// CONFIDENTIAL proves nothing about a CONFIDENTIAL watermark.
    pub text_extracted: bool,
    /// Whether the watermark's pixels show: at least 6 pixels inside
    /// `bounds` moved against the source render by half of what its colour
    /// and opacity move a white pixel (at least 4, at most 48 per channel).
    /// False for a background watermark under an opaque image; `None` when
    /// the page is past the verification render budget.
    pub visible_in_render: Option<bool>,
    /// Existing text the watermark hides: each text span under `bounds`
    /// with at least 6 of its dark pixels (luma 128 or less in the source
    /// render) lightened by 48 or more in a channel. A translucent or
    /// background watermark hides none; an opaque, lighter foreground one
    /// hides what its glyphs cross. Not measured: a watermark as dark as the
    /// text, which merges with its ink instead of lightening it.
    pub occluded_text: Vec<String>,
}

/// What a watermark proved about its own output.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WatermarkReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub page_count: u32,
    pub text: String,
    pub layer: WatermarkLayer,
    /// One per targeted page, in page order.
    pub placements: Vec<WatermarkPlacement>,
    pub font: &'static str,
    /// Always true: the watermark is a real text object, so it can be
    /// selected, searched and extracted like the page's own text.
    pub text_selectable: bool,
    /// Drawing never removes underlying text or images.
    pub content_removal_performed: bool,
}

/// A PNG or JPEG placed on a page, fitted inside `rect`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "An image (a logo, a stamp, a picture of a signature) placed on a page. \
                       rect is [left, bottom, right, top] in PDF points, origin bottom-left; the \
                       image stays upright as the page is displayed. asset names a PNG or JPEG \
                       the host resolves (GlassWork: a file path the run may read). A picture of \
                       a signature is not a digital signature."
    )
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct StampImageOp {
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub page: u32,
    pub rect: [f32; 4],
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub asset: String,
    /// Fit inside `rect` at the image's own aspect ratio, centred (default);
    /// false stretches it to fill `rect`.
    #[serde(default = "default_preserve_aspect")]
    pub preserve_aspect: bool,
}

fn default_preserve_aspect() -> bool {
    true
}

/// What an image stamp proved about its own output.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StampImageReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub page_count: u32,
    pub page: u32,
    /// The reference as given; the host resolved it.
    pub asset: String,
    /// SHA-256 (hex) and size of the bytes the host resolved.
    pub asset_sha256: String,
    pub asset_bytes: usize,
    /// `png` or `jpeg`.
    pub format: &'static str,
    /// As displayed: after the EXIF orientation, if the asset carries one.
    pub width_px: u32,
    pub height_px: u32,
    /// `[left, bottom, right, top]` of the placed image, measured from the
    /// placed object.
    pub placed_bounds: [f32; 4],
    /// Whether the image shows: at least 6 pixels inside `placed_bounds`
    /// changed colour against the source render. False for an image the
    /// same colour as what it covers; `None` past the verification render
    /// budget. (A rect off the page's visible box is refused, not placed.)
    pub visible_in_render: Option<bool>,
    /// Existing text under the image. It stays in the file, extractable:
    /// covering is not removal. Disclosed, not failed: covering a line is
    /// often the point (a signature over its line), so the caller relays it.
    pub covered_text: Vec<String>,
    /// Always false: GlassPDF cannot sign.
    pub digital_signature: bool,
    pub note: &'static str,
    pub content_removal_performed: bool,
}

const NOT_A_SIGNATURE: &str = "An image of a signature is not a cryptographic signature: GlassPDF \
     cannot sign, and this image proves nothing about who placed it.";

/// A PNG or JPEG the host resolved, checked and ready to place.
struct StampAsset {
    bytes: Vec<u8>,
    format: &'static str,
    width: u32,
    height: u32,
    /// The pixels to embed, turned upright; `None` embeds a JPEG as it
    /// came.
    decoded: Option<image::DynamicImage>,
}

impl PdfDocument {
    /// Draw `op`'s watermark on each targeted page, returning the new
    /// document and what was verified in it. `self` is untouched.
    pub fn watermark(&self, op: &WatermarkOp) -> Result<(PdfDocument, WatermarkReport), PdfError> {
        validate_watermark(op)?;
        let _pdfium_guard = backend::operation_guard();
        self.ensure_permitted("watermark", PdfWritePermission::ModifyContents)?;
        let pages = optional_page_list("watermark", op.pages.as_deref(), self.page_count())?;
        let mut scratch = self.scratch()?;
        let font = scratch
            .fonts_mut()
            .load_true_type_from_bytes(OVERLAY_FONT, true)
            .map_err(|error| {
                PdfError::backend(format!("Could not embed the watermark font: {error}"))
            })?;
        let mut placements = Vec::with_capacity(pages.len());
        for &page_number in &pages {
            crate::hooks::check_cancelled(self.hooks().as_ref())?;
            let bounds = place_watermark(&scratch, page_number, op, font)?;
            placements.push(WatermarkPlacement {
                page: page_number,
                bounds,
                text_extracted: false,
                visible_in_render: None,
                occluded_text: Vec::new(),
            });
        }
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        drop(scratch);
        self.measure_watermark(op, &output, &mut placements)?;
        let report = WatermarkReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            page_count: output.page_count() as u32,
            text: op.text.clone(),
            layer: op.layer,
            placements,
            font: "Inter (embedded)",
            text_selectable: true,
            content_removal_performed: false,
        };
        Ok((output, report))
    }

    /// `watermark`'s checks on `output`, a document that claims to be this
    /// one with `op` applied: `report` with each placement's extraction,
    /// visibility and occlusion measured in `output` instead, against the
    /// same source render.
    pub(crate) fn recheck_watermark(
        &self,
        op: &WatermarkOp,
        report: &WatermarkReport,
        output: &PdfDocument,
    ) -> Result<WatermarkReport, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let mut placements = report.placements.clone();
        self.measure_watermark(op, output, &mut placements)?;
        Ok(WatermarkReport {
            output_revision: output.revision()?.clone(),
            placements,
            ..report.clone()
        })
    }

    /// Fill in each placement's `text_extracted`, `visible_in_render` and
    /// `occluded_text` from `output`, against a fresh parse of this
    /// document: the text must occur on the output page more often than on
    /// the source page. A page past the verification render budget keeps
    /// `visible_in_render` `None` and lists no occlusion. Caller holds the
    /// PDFium guard.
    fn measure_watermark(
        &self,
        op: &WatermarkOp,
        output: &PdfDocument,
        placements: &mut [WatermarkPlacement],
    ) -> Result<(), PdfError> {
        let hooks = self.hooks().as_ref();
        let source = self.scratch()?;
        let page_count = output.inner().pages().len();
        let threshold = faint_threshold(op.color, op.opacity);
        let wanted = normalize(&op.text);
        let occurrences = |document: &PdfiumDocument<'_>, index| -> Result<usize, PdfError> {
            Ok(normalize(&page_text(document, index)?)
                .matches(&wanted)
                .count())
        };
        for placement in placements.iter_mut() {
            let index = page_index(placement.page, page_count)?;
            placement.text_extracted =
                occurrences(output.inner(), index)? > occurrences(&source, index)?;
            placement.visible_in_render = None;
            placement.occluded_text.clear();
            let spans = {
                let page = pdfium::page_at(&source, placement.page as usize)?;
                pdfium::page_text_spans(&page)
            };
            let under = spans
                .iter()
                .filter(|span| overlay::rects_overlap(span.bbox, placement.bounds))
                .collect::<Vec<_>>();
            let targets = std::iter::once(placement.bounds)
                .chain(under.iter().map(|span| span.bbox))
                .map(|rect| Some((index, rect)))
                .collect::<Vec<_>>();
            let crops = match crop_rects(&source, &targets, hooks)
                .and_then(|before| Ok((before, crop_rects(output.inner(), &targets, hooks)?)))
            {
                Ok(crops) => crops,
                Err(error) if error.kind == PdfErrorKind::LimitExceeded => continue,
                Err(error) => return Err(error),
            };
            let (before, now) = crops;
            placement.visible_in_render = (!before[0].is_empty()
                && before[0].len() == now[0].len())
            .then(|| shifted_pixels(&before[0], &now[0], threshold) >= MIN_COLOR_PIXELS);
            for (span, (before, now)) in under.iter().zip(before.iter().zip(&now).skip(1)) {
                if ink_lightened(before, now) >= MIN_COLOR_PIXELS {
                    placement.occluded_text.push(span.text.clone());
                }
            }
        }
        Ok(())
    }

    /// Place `op`'s image on its page, returning the new document and what
    /// was verified in it. `self` is untouched. The asset is resolved
    /// through the document's hooks only after the write is known to be
    /// permitted and the rect to meet the page's visible box, and checked
    /// before anything is decoded.
    pub fn stamp_image(
        &self,
        op: &StampImageOp,
    ) -> Result<(PdfDocument, StampImageReport), PdfError> {
        validate_rect("stamp_image", op.page, op.rect)?;
        {
            let _pdfium_guard = backend::operation_guard();
            self.ensure_rewrite_allowed()?;
            self.ensure_permitted("stamp_image", PdfWritePermission::ModifyContents)?;
            page_index(op.page, self.page_count() as PdfPageIndex)?;
            let (_, visible) = page_frame(&pdfium::page_at(self.inner(), op.page as usize)?);
            if !overlay::rects_overlap(visible, op.rect) {
                return Err(PdfError::invalid(format!(
                    "stamp_image rect {:?} on page {} lies outside the page's visible box \
                     {visible:?}, where no viewer shows it. Nothing was written.",
                    op.rect, op.page
                )));
            }
        }
        let asset = self.resolve_stamp_asset(&op.asset)?;
        let _pdfium_guard = backend::operation_guard();
        let scratch = self.scratch()?;
        let placed_bounds = place_image(&scratch, op, &asset)?;
        let output = save_as_document(&scratch, self.hooks(), self.password())?;
        drop(scratch);
        let covered_text = {
            let source = self.scratch()?;
            let page = pdfium::page_at(&source, op.page as usize)?;
            pdfium::page_text_spans(&page)
                .into_iter()
                .filter(|span| overlay::rects_overlap(span.bbox, placed_bounds))
                .map(|span| span.text)
                .collect()
        };
        let visible_in_render = self.stamp_visible(op.page, placed_bounds, &output)?;
        let report = StampImageReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            page_count: output.page_count() as u32,
            page: op.page,
            asset: op.asset.clone(),
            asset_sha256: format!("{:x}", sha2::Sha256::digest(&asset.bytes)),
            asset_bytes: asset.bytes.len(),
            format: asset.format,
            width_px: asset.width,
            height_px: asset.height,
            placed_bounds,
            visible_in_render,
            covered_text,
            digital_signature: false,
            note: NOT_A_SIGNATURE,
            content_removal_performed: false,
        };
        Ok((output, report))
    }

    /// `stamp_image`'s check on `output`: `report` with the image's
    /// visibility measured there, against the same source render.
    pub(crate) fn recheck_stamp_image(
        &self,
        report: &StampImageReport,
        output: &PdfDocument,
    ) -> Result<StampImageReport, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        Ok(StampImageReport {
            output_revision: output.revision()?.clone(),
            visible_in_render: self.stamp_visible(report.page, report.placed_bounds, output)?,
            ..report.clone()
        })
    }

    /// Whether `bounds` on `page` changed colour between a fresh parse of
    /// this document and `output`; `None` past the render budget. Caller
    /// holds the PDFium guard.
    fn stamp_visible(
        &self,
        page: u32,
        bounds: [f32; 4],
        output: &PdfDocument,
    ) -> Result<Option<bool>, PdfError> {
        let hooks = self.hooks().as_ref();
        rect_changed(
            &self.scratch()?,
            output.inner(),
            page,
            bounds,
            COLOR_DELTA,
            hooks,
        )
    }

    /// The asset `reference` names, from the host, checked: at most
    /// `limits.max_image_bytes`, a PNG or JPEG by its signature, and at most
    /// `limits.max_image_pixels` by its header, before any pixel is
    /// decoded. A PNG, or a JPEG with an EXIF orientation other than
    /// upright, is then decoded under those same bounds and turned as its
    /// orientation says.
    fn resolve_stamp_asset(&self, reference: &str) -> Result<StampAsset, PdfError> {
        let limits = PdfLimits::CURRENT;
        let bytes = self
            .hooks()
            .resolve_asset(reference, limits.max_image_bytes)?;
        if bytes.len() > limits.max_image_bytes {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "stamp_image refused: {reference:?} is {} bytes; the limit \
                     (limits.max_image_bytes) is {}. Nothing was written.",
                    bytes.len(),
                    limits.max_image_bytes
                ),
            ));
        }
        let (format, name) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            (image::ImageFormat::Png, "png")
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            (image::ImageFormat::Jpeg, "jpeg")
        } else {
            let seen = if bytes.starts_with(b"GIF8") {
                "a GIF"
            } else if bytes.is_empty() {
                "empty"
            } else {
                "neither"
            };
            return Err(PdfError::unsupported(format!(
                "stamp_image refused: {reference:?} is {seen}; stamps take PNG or JPEG only. \
                 Nothing was written."
            )));
        };
        let reader = |bytes: &[u8]| {
            image::ImageReader::with_format(std::io::Cursor::new(bytes.to_vec()), format)
        };
        let unreadable = |error: image::ImageError| {
            PdfError::invalid(format!(
                "stamp_image refused: {reference:?} is not a readable {name}: {error}. Nothing \
                 was written."
            ))
        };
        let (width, height) = reader(&bytes).into_dimensions().map_err(unreadable)?;
        let pixels = u64::from(width) * u64::from(height);
        if pixels > limits.max_image_pixels {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "stamp_image refused: {reference:?} is {width} x {height} = {pixels} pixels; \
                     the limit (limits.max_image_pixels) is {}. Nothing was written.",
                    limits.max_image_pixels
                ),
            ));
        }
        if pixels == 0 {
            return Err(PdfError::invalid(format!(
                "stamp_image refused: {reference:?} has no pixels. Nothing was written."
            )));
        }
        let mut reader = reader(&bytes);
        let mut bounds = image::Limits::default();
        bounds.max_image_width = Some(width);
        bounds.max_image_height = Some(height);
        // RGBA16 is the widest either decodes to.
        bounds.max_alloc = Some(pixels * 8);
        reader.limits(bounds);
        let mut decoder = reader.into_decoder().map_err(unreadable)?;
        let orientation = image::ImageDecoder::orientation(&mut decoder).map_err(unreadable)?;
        // A JPEG shown as stored is embedded as it came; a PNG, or a JPEG
        // its EXIF turns or flips, is decoded under those bounds and turned
        // as the tag says, so it shows as the camera held it.
        if format == image::ImageFormat::Jpeg
            && orientation == image::metadata::Orientation::NoTransforms
        {
            return Ok(StampAsset {
                bytes,
                format: name,
                width,
                height,
                decoded: None,
            });
        }
        let mut decoded = image::DynamicImage::from_decoder(decoder).map_err(unreadable)?;
        decoded.apply_orientation(orientation);
        Ok(StampAsset {
            bytes,
            format: name,
            width: decoded.width(),
            height: decoded.height(),
            decoded: Some(decoded),
        })
    }
}

/// Refuse a watermark GlassPDF would draw wrongly or not at all, before
/// anything is read.
fn validate_watermark(op: &WatermarkOp) -> Result<(), PdfError> {
    if op.text.trim().is_empty() {
        return Err(PdfError::invalid("watermark text must not be empty"));
    }
    if op.text.contains(['\n', '\r']) {
        return Err(PdfError::invalid(
            "watermark text must be one line; apply a second watermark for a second line",
        ));
    }
    refuse_long_drawn_text("watermark text", &op.text)?;
    refuse_missing_glyphs("watermark text", &op.text)?;
    if !op.size.is_finite() || op.size <= 0.0 || op.size > MAX_WATERMARK_SIZE {
        return Err(PdfError::invalid(format!(
            "watermark size must be above 0 and at most {MAX_WATERMARK_SIZE} points; got {}",
            op.size
        )));
    }
    if !op.opacity.is_finite() || op.opacity <= 0.0 || op.opacity > 1.0 {
        return Err(PdfError::invalid(format!(
            "watermark opacity must be above 0 and at most 1; got {}",
            op.opacity
        )));
    }
    if !op.rotation_degrees.is_finite() {
        return Err(PdfError::invalid(
            "watermark rotation_degrees must be finite",
        ));
    }
    Ok(())
}

/// Refuse a rect that is not `[left, bottom, right, top]` with area.
pub(super) fn validate_rect(what: &str, page: u32, rect: [f32; 4]) -> Result<(), PdfError> {
    let [left, bottom, right, top] = rect;
    if !rect.iter().all(|value| value.is_finite()) || right <= left || top <= bottom {
        return Err(PdfError::invalid(format!(
            "{what} rect on page {page} must be [left, bottom, right, top] with right > left and \
             top > bottom; got {rect:?}"
        )));
    }
    Ok(())
}

/// The quarter turns clockwise page `page` is displayed at, and its
/// visible box (the CropBox, else the MediaBox) in user space as `[left,
/// bottom, right, top]`. A page with neither (a damaged file) is the size
/// PDFium draws it at, from the origin.
pub(super) fn page_frame(page: &PdfPage<'_>) -> (i64, [f32; 4]) {
    let turns = rotation_turns(page.rotation().unwrap_or(PdfPageRenderRotation::None));
    let boundaries = page.boundaries();
    let visible = match boundaries.crop().or_else(|_| boundaries.media()) {
        Ok(visible) => {
            let (left, right) = (visible.bounds.left().value, visible.bounds.right().value);
            let (bottom, top) = (visible.bounds.bottom().value, visible.bounds.top().value);
            [
                left.min(right),
                bottom.min(top),
                left.max(right),
                bottom.max(top),
            ]
        }
        // Displayed width and height, turned back into user space.
        Err(_) if turns % 2 == 1 => [0.0, 0.0, page.height().value, page.width().value],
        Err(_) => [0.0, 0.0, page.width().value, page.height().value],
    };
    (turns, visible)
}

/// Place one page's watermark and return its measured bounds. The text is
/// measured detached, turned about its own centre, then moved to the page
/// centre, so it is centred however long it is. A page shown turned by
/// `/Rotate` gets the same turn added, so the watermark reads at
/// `rotation_degrees` as displayed.
fn place_watermark(
    document: &PdfiumDocument<'_>,
    page_number: u32,
    op: &WatermarkOp,
    font: PdfFontToken,
) -> Result<[f32; 4], PdfError> {
    let mut page = pdfium::page_at(document, page_number as usize)?;
    let (turns, [left, bottom, right, top]) = page_frame(&page);
    let (centre_x, centre_y) = ((left + right) / 2.0, (bottom + top) / 2.0);
    let placed = |error: PdfiumError| {
        PdfError::backend(format!(
            "Could not place the watermark on page {page_number}: {error}"
        ))
    };
    let mut object = PdfPageTextObject::new(document, &op.text, font, PdfPoints::new(op.size))
        .map_err(placed)?;
    let own = object.bounds().map_err(placed)?.to_rect();
    let alpha = (op.opacity * 255.0).round().clamp(1.0, 255.0) as u8;
    let [red, green, blue] = op.color;
    object
        .set_fill_color(PdfColor::new(red, green, blue, alpha))
        .map_err(placed)?;
    object
        .translate(
            PdfPoints::new(-(own.left().value + own.right().value) / 2.0),
            PdfPoints::new(-(own.bottom().value + own.top().value) / 2.0),
        )
        .map_err(placed)?;
    object
        .rotate_counter_clockwise_degrees(op.rotation_degrees + 90.0 * turns as f32)
        .map_err(placed)?;
    object
        .translate(PdfPoints::new(centre_x), PdfPoints::new(centre_y))
        .map_err(placed)?;
    let object = PdfPageObject::Text(object);
    let placed_object = match op.layer {
        WatermarkLayer::Foreground => page.objects_mut().add_object(object),
        WatermarkLayer::Background => page.objects_mut().insert_object_at_index(0, object),
    }
    .map_err(placed)?;
    let rect = placed_object.bounds().map_err(placed)?.to_rect();
    Ok([
        rect.left().value,
        rect.bottom().value,
        rect.right().value,
        rect.top().value,
    ])
}

/// Place `asset` in `op.rect` and return the placed bounds. The image is
/// sized in the page's displayed orientation, fitted at its aspect ratio
/// unless `preserve_aspect` is off, turned against `/Rotate` so it shows
/// upright, and centred in `rect`.
fn place_image(
    document: &PdfiumDocument<'_>,
    op: &StampImageOp,
    asset: &StampAsset,
) -> Result<[f32; 4], PdfError> {
    let mut page = pdfium::page_at(document, op.page as usize)?;
    let (turns, _) = page_frame(&page);
    let placed = |error: PdfiumError| {
        PdfError::backend(format!(
            "Could not place the image on page {}: {error}",
            op.page
        ))
    };
    let [left, bottom, right, top] = op.rect;
    let (mut width, mut height) = (right - left, top - bottom);
    if turns % 2 == 1 {
        std::mem::swap(&mut width, &mut height);
    }
    if op.preserve_aspect {
        let scale = (width / asset.width as f32).min(height / asset.height as f32);
        width = asset.width as f32 * scale;
        height = asset.height as f32 * scale;
    }
    let mut object = match &asset.decoded {
        Some(decoded) => PdfPageImageObject::new(document, decoded),
        None => PdfPageImageObject::new_from_jpeg_reader(
            document,
            std::io::Cursor::new(asset.bytes.clone()),
        ),
    }
    .map_err(placed)?;
    object.scale(width, height).map_err(placed)?;
    object
        .translate(PdfPoints::new(-width / 2.0), PdfPoints::new(-height / 2.0))
        .map_err(placed)?;
    object
        .rotate_counter_clockwise_degrees(90.0 * turns as f32)
        .map_err(placed)?;
    object
        .translate(
            PdfPoints::new((left + right) / 2.0),
            PdfPoints::new((bottom + top) / 2.0),
        )
        .map_err(placed)?;
    let placed_object = page
        .objects_mut()
        .add_image_object(object)
        .map_err(placed)?;
    let rect = placed_object.bounds().map_err(placed)?.to_rect();
    Ok([
        rect.left().value,
        rect.bottom().value,
        rect.right().value,
        rect.top().value,
    ])
}

/// Whether `rect` on `page` changed colour between `before` and `now`, each
/// rendered for verification: at least `MIN_COLOR_PIXELS` pixels moved by
/// `threshold` or more in a channel. `None` past the render budget, or
/// where the rect crops nothing. Caller holds the PDFium guard.
fn rect_changed(
    before: &PdfiumDocument<'_>,
    now: &PdfiumDocument<'_>,
    page: u32,
    rect: [f32; 4],
    threshold: u8,
    hooks: &dyn PdfHooks,
) -> Result<Option<bool>, PdfError> {
    let target = [Some((page as PdfPageIndex - 1, rect))];
    let crops = crop_rects(before, &target, hooks)
        .and_then(|was| Ok((was, crop_rects(now, &target, hooks)?)));
    match crops {
        Ok((was, is)) => Ok((!was[0].is_empty() && was[0].len() == is[0].len())
            .then(|| shifted_pixels(&was[0], &is[0], threshold) >= MIN_COLOR_PIXELS)),
        Err(error) if error.kind == PdfErrorKind::LimitExceeded => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether `bounds` on `page` renders unlike in `output` and in `expected`
/// by a stamp's visibility rule (6+ pixels moved by 48 or more in a
/// channel): how `verify_transaction` holds the image a supplied output
/// shows to the one the replay placed, so another image fails. `None` when
/// it cannot be measured.
pub(crate) fn stamp_renders_unlike(
    output: &PdfDocument,
    expected: &PdfDocument,
    page: u32,
    bounds: [f32; 4],
) -> Result<Option<bool>, PdfError> {
    let _pdfium_guard = backend::operation_guard();
    let hooks = output.hooks().as_ref();
    rect_changed(
        expected.inner(),
        output.inner(),
        page,
        bounds,
        COLOR_DELTA,
        hooks,
    )
}

/// [`stamp_renders_unlike`] for `op`'s watermark, at its own visibility
/// threshold ([`faint_threshold`]): a watermark in another colour, size or
/// angle fails; one whose opacity moves pixels by less than that threshold
/// passes.
pub(crate) fn watermark_renders_unlike(
    op: &WatermarkOp,
    output: &PdfDocument,
    expected: &PdfDocument,
    page: u32,
    bounds: [f32; 4],
) -> Result<Option<bool>, PdfError> {
    let _pdfium_guard = backend::operation_guard();
    let threshold = faint_threshold(op.color, op.opacity);
    let hooks = output.hooks().as_ref();
    rect_changed(
        expected.inner(),
        output.inner(),
        page,
        bounds,
        threshold,
        hooks,
    )
}

/// Half of what `color` at `opacity` moves a white pixel in its most-moved
/// channel, at least 4 and at most the annotation check's 48: the per-
/// channel shift a watermark pixel must show to count.
fn faint_threshold(color: [u8; 3], opacity: f32) -> u8 {
    let reach = color.iter().map(|channel| 255 - channel).max().unwrap_or(0);
    ((f32::from(reach) * opacity / 2.0).round() as u8).clamp(4, 48)
}

/// Pixels whose colour moved by at least `threshold` in any channel.
fn shifted_pixels(before: &[[u8; 3]], now: &[[u8; 3]], threshold: u8) -> usize {
    before
        .iter()
        .zip(now)
        .filter(|(was, is)| {
            was.iter()
                .zip(is.iter())
                .any(|(a, b)| a.abs_diff(*b) >= threshold)
        })
        .count()
}

/// Dark pixels of `before` (luma 128 or less) that got lighter by at least
/// 48 in some channel in `now`: text ink something drew over.
fn ink_lightened(before: &[[u8; 3]], now: &[[u8; 3]]) -> usize {
    use image::Pixel as _;
    if before.len() != now.len() {
        return 0;
    }
    before
        .iter()
        .zip(now)
        .filter(|(was, is)| {
            image::Rgb(**was).to_luma().0[0] <= 128
                && was
                    .iter()
                    .zip(is.iter())
                    .any(|(a, b)| b.saturating_sub(*a) >= 48)
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{
        assemble_pdf, pdfium_or_skip, representative_png, TestAssets, REPRESENTATIVE_ASSET,
    };
    use crate::{PdfOperation, PdfTransaction, PdfVerificationStatus};
    use std::sync::Arc;

    fn generated(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/pdf/generated")
                .join(name),
        )
        .unwrap()
    }

    /// `bytes` opened with hooks that resolve each `(reference, bytes)`.
    fn open_with(bytes: Vec<u8>, assets: &[(&str, Vec<u8>)]) -> Option<PdfDocument> {
        let hooks = TestAssets(
            assets
                .iter()
                .map(|(name, bytes)| (name.to_string(), bytes.clone()))
                .collect(),
        );
        pdfium_or_skip(PdfDocument::open_with_hooks(bytes, Arc::new(hooks)), "open")
    }

    fn watermark(text: &str) -> WatermarkOp {
        WatermarkOp {
            text: text.to_string(),
            pages: None,
            size: default_watermark_size(),
            color: default_watermark_color(),
            opacity: default_watermark_opacity(),
            rotation_degrees: default_watermark_rotation(),
            layer: WatermarkLayer::Foreground,
        }
    }

    fn stamp(page: u32, rect: [f32; 4], asset: &str) -> StampImageOp {
        StampImageOp {
            page,
            rect,
            asset: asset.to_string(),
            preserve_aspect: true,
        }
    }

    fn apply(document: &PdfDocument, edits: Vec<PdfOperation>) -> crate::PdfEditReceipt {
        document
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits,
            })
            .unwrap()
            .1
    }

    fn raster(document: &PdfDocument, page: usize, width: u32) -> image::RgbImage {
        image::load_from_memory(&document.render_page(page, width).unwrap())
            .unwrap()
            .to_rgb8()
    }

    fn encode(image: image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    /// Three pages, the watermark on pages 1 and 3: each page carries it
    /// in its text layer and in its pixels, centred, and page 2 is left
    /// alone (the receipt's preservation compares it). Every default
    /// applies: 48 pt, 20% grey, 45 degrees, foreground.
    #[test]
    fn a_watermark_shows_and_extracts_on_every_targeted_page_only() {
        let bytes = crate::test_support::text_pdf(
            "Watermark probe",
            &(1..=120)
                .map(|line| format!("Line {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let Some(document) = open_with(bytes, &[]) else {
            return;
        };
        assert_eq!(document.page_count(), 3);
        let op = WatermarkOp {
            pages: Some(vec![1, 3]),
            ..watermark("CONFIDENTIAL")
        };
        let (output, report) = document.watermark(&op).unwrap();
        assert_eq!(report.placements.len(), 2);
        for placement in &report.placements {
            assert!(placement.text_extracted, "{placement:?}");
            assert_eq!(placement.visible_in_render, Some(true), "{placement:?}");
            assert!(placement.occluded_text.is_empty(), "{placement:?}");
            let [left, bottom, right, top] = placement.bounds;
            // Centred on the Letter page, turned 45 degrees: a square box.
            assert!(((left + right) / 2.0 - 306.0).abs() < 1.0, "{placement:?}");
            assert!(((bottom + top) / 2.0 - 396.0).abs() < 1.0, "{placement:?}");
            assert!(
                ((right - left) - (top - bottom)).abs() < 1.0,
                "{placement:?}"
            );
        }
        assert!(report.text_selectable && !report.content_removal_performed);
        for (page, carries) in [(1, true), (2, false), (3, true)] {
            let text = output.page_content(page).unwrap().text_spans;
            assert_eq!(
                text.iter().any(|span| span.text.contains("CONFIDENTIAL")),
                carries,
                "page {page}"
            );
        }
        let receipt = apply(&document, vec![PdfOperation::Watermark(op)]);
        assert!(receipt.verification.passed, "{receipt:#?}");
        assert_eq!(receipt.preservation.untouched_pages, [2]);
    }

    /// long.pdf page 1, a vertical watermark crossing its one line of
    /// text. In the background the text keeps its ink and nothing is
    /// occluded, yet the watermark shows around it; in the foreground at
    /// opacity 1 the text it crosses is reported, and the receipt fails.
    #[test]
    fn a_background_watermark_keeps_text_ink_and_an_opaque_foreground_one_is_reported() {
        let Some(document) = open_with(generated("long.pdf"), &[]) else {
            return;
        };
        let crossing = |layer, opacity| WatermarkOp {
            pages: Some(vec![1]),
            rotation_degrees: 90.0,
            opacity,
            layer,
            ..watermark("CONFIDENTIAL")
        };
        let spans = document.page_content(1).unwrap().text_spans;
        let (_, background) = document
            .watermark(&crossing(WatermarkLayer::Background, 1.0))
            .unwrap();
        let placement = &background.placements[0];
        assert!(
            spans
                .iter()
                .any(|span| overlay::rects_overlap(span.bbox, placement.bounds)),
            "the watermark must cross the text: {placement:?} {spans:?}"
        );
        assert_eq!(placement.visible_in_render, Some(true), "{placement:?}");
        assert!(placement.occluded_text.is_empty(), "{placement:?}");
        assert!(placement.text_extracted);

        let (_, foreground) = document
            .watermark(&crossing(WatermarkLayer::Foreground, 1.0))
            .unwrap();
        let occluded = &foreground.placements[0].occluded_text;
        assert!(
            occluded.iter().any(|text| text.contains("Long fixture")),
            "{foreground:#?}"
        );
        let receipt = apply(
            &document,
            vec![PdfOperation::Watermark(crossing(
                WatermarkLayer::Foreground,
                1.0,
            ))],
        );
        assert_eq!(
            receipt.verification.status,
            PdfVerificationStatus::Failed,
            "{receipt:#?}"
        );
        assert!(receipt.verification.text_occluded[0].starts_with("page 1: "));
        // The default 20% foreground watermark hides nothing it crosses.
        let (_, faint) = document
            .watermark(&crossing(WatermarkLayer::Foreground, 0.2))
            .unwrap();
        assert!(faint.placements[0].occluded_text.is_empty(), "{faint:#?}");
        assert_eq!(faint.placements[0].visible_in_render, Some(true));
    }

    /// scan.pdf is one opaque full-page image. A background watermark goes
    /// under it: still in the text layer, but not visible, so the receipt
    /// fails instead of claiming it was placed. The foreground one shows.
    #[test]
    fn a_background_watermark_under_an_opaque_image_is_reported_not_visible() {
        let Some(document) = open_with(generated("scan.pdf"), &[]) else {
            return;
        };
        let under = WatermarkOp {
            layer: WatermarkLayer::Background,
            ..watermark("DRAFT")
        };
        let receipt = apply(&document, vec![PdfOperation::Watermark(under)]);
        assert_eq!(
            receipt.verification.stamps_not_visible,
            ["watermark on page 1"]
        );
        assert!(receipt.verification.watermarks_missing.is_empty());
        assert!(!receipt.verification.passed);
        let receipt = apply(&document, vec![PdfOperation::Watermark(watermark("DRAFT"))]);
        assert!(receipt.verification.passed, "{receipt:#?}");
    }

    /// On a page shown turned by `/Rotate 90`, a 0-degree watermark reads
    /// horizontally as displayed: in user space it runs vertically.
    #[test]
    fn a_watermark_reads_at_its_angle_as_the_page_is_displayed() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate 90 >>".to_string(),
        ]);
        let Some(document) = open_with(bytes, &[]) else {
            return;
        };
        let (output, report) = document
            .watermark(&WatermarkOp {
                rotation_degrees: 0.0,
                ..watermark("SIDEWAYS")
            })
            .unwrap();
        let [left, bottom, right, top] = report.placements[0].bounds;
        assert!(top - bottom > 3.0 * (right - left), "{report:#?}");
        // Displayed 792 wide by 612 tall: the ink spans far more columns
        // than rows.
        let shown = raster(&output, 1, 792);
        let (mut columns, mut rows) = (Vec::new(), Vec::new());
        for (x, y, pixel) in shown.enumerate_pixels() {
            if pixel.0 != [255, 255, 255] {
                columns.push(x);
                rows.push(y);
            }
        }
        let span = |values: &[u32]| values.iter().max().unwrap() - values.iter().min().unwrap();
        assert!(
            span(&columns) > 3 * span(&rows),
            "{} x {}",
            span(&columns),
            span(&rows)
        );
    }

    /// The text-layer check is real: a curly apostrophe, which Inter draws
    /// but PDFium extracts as U+02BC, leaves the watermark out of the text
    /// layer as written, and the receipt fails on it instead of passing.
    #[test]
    fn a_watermark_the_text_layer_does_not_yield_fails_the_receipt() {
        let Some(document) = open_with(generated("long.pdf"), &[]) else {
            return;
        };
        let op = WatermarkOp {
            pages: Some(vec![1]),
            ..watermark("DON\u{2019}T COPY")
        };
        let (output, report) = document.watermark(&op).unwrap();
        assert!(!report.placements[0].text_extracted, "{report:#?}");
        assert_eq!(report.placements[0].visible_in_render, Some(true));
        assert!(output.plain_text().unwrap().contains("DON\u{2BC}T COPY"));
        let receipt = apply(&document, vec![PdfOperation::Watermark(op)]);
        assert_eq!(receipt.verification.watermarks_missing, ["page 1"]);
        assert!(!receipt.verification.passed);
    }

    /// A page that already says DRAFT proves nothing about a DRAFT
    /// watermark: its text layer must yield the words once more than the
    /// source page does. Checked against the unwatermarked page itself,
    /// the watermark does not extract; on its real output it does.
    #[test]
    fn a_watermark_whose_words_the_page_already_has_must_add_one() {
        let Some(document) = open_with(
            crate::test_support::text_pdf("Notice", "DRAFT - do not circulate"),
            &[],
        ) else {
            return;
        };
        let op = watermark("DRAFT");
        let (_, report) = document.watermark(&op).unwrap();
        assert!(report.placements[0].text_extracted, "{report:#?}");
        let unwatermarked = document.recheck_watermark(&op, &report, &document).unwrap();
        assert!(
            !unwatermarked.placements[0].text_extracted,
            "{unwatermarked:#?}"
        );
    }

    /// A page with no box at all (a damaged file; PDFium draws it at its
    /// default Letter size) is centred on that size, turned or not, instead
    /// of refusing the watermark.
    #[test]
    fn a_page_without_a_box_centres_its_watermark_on_the_size_pdfium_draws() {
        for rotate in ["", " /Rotate 90"] {
            let bytes = assemble_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
                format!("<< /Type /Page /Parent 2 0 R{rotate} >>"),
            ]);
            let Some(document) = open_with(bytes, &[]) else {
                return;
            };
            let (_, report) = document.watermark(&watermark("NO BOX")).unwrap();
            let [left, bottom, right, top] = report.placements[0].bounds;
            assert!(
                ((left + right) / 2.0 - 306.0).abs() < 1.0
                    && ((bottom + top) / 2.0 - 396.0).abs() < 1.0,
                "{rotate:?}: {report:#?}"
            );
            assert_eq!(report.placements[0].visible_in_render, Some(true));
        }
    }

    /// Requests GlassPDF would draw wrongly are refused before anything is
    /// read: empty, multi-line or undrawable text, a size, opacity or
    /// angle out of range, a page out of range or listed twice.
    #[test]
    fn watermark_requests_it_cannot_draw_are_refused() {
        let Some(document) = open_with(generated("long.pdf"), &[]) else {
            return;
        };
        for (op, named) in [
            (watermark(" "), "must not be empty"),
            (watermark("TWO\nLINES"), "one line"),
            (watermark("机密"), MISSING_GLYPH_REFUSAL),
            (
                WatermarkOp {
                    size: 0.0,
                    ..watermark("X")
                },
                "size",
            ),
            (
                WatermarkOp {
                    size: 501.0,
                    ..watermark("X")
                },
                "size",
            ),
            (
                WatermarkOp {
                    opacity: 0.0,
                    ..watermark("X")
                },
                "opacity",
            ),
            (
                WatermarkOp {
                    opacity: 1.5,
                    ..watermark("X")
                },
                "opacity",
            ),
            (
                WatermarkOp {
                    rotation_degrees: f32::NAN,
                    ..watermark("X")
                },
                "rotation_degrees",
            ),
            (
                WatermarkOp {
                    pages: Some(vec![121]),
                    ..watermark("X")
                },
                "out of range",
            ),
            (
                WatermarkOp {
                    pages: Some(vec![2, 2]),
                    ..watermark("X")
                },
                "listed twice",
            ),
        ] {
            let error = document.watermark(&op).unwrap_err();
            assert!(error.message.contains(named), "{named}: {error}");
        }
    }

    /// A PNG and a JPEG each show inside their rect at the image's aspect
    /// ratio, centred: the PNG as a soft-masked bitmap, the JPEG embedded
    /// as it came (`DCTDecode`). The report names the asset's hash and
    /// size, and says the image is not a signature.
    #[test]
    fn a_png_and_a_jpeg_stamp_show_inside_their_rect() {
        let png = representative_png();
        let photo = image::RgbImage::from_fn(64, 32, |x, _| {
            image::Rgb(if x < 32 { [200, 30, 30] } else { [30, 30, 200] })
        });
        let jpeg = encode(
            image::DynamicImage::ImageRgb8(photo),
            image::ImageFormat::Jpeg,
        );
        let Some(document) = open_with(
            crate::test_support::text_pdf("Stamp probe", "Signature:"),
            &[("sig.png", png.clone()), ("photo.jpg", jpeg.clone())],
        ) else {
            return;
        };
        for (asset, bytes, format, filter) in [
            ("sig.png", &png, "png", "FlateDecode"),
            ("photo.jpg", &jpeg, "jpeg", "DCTDecode"),
        ] {
            // 100 x 100 points; a 2:1 image fills its width, centred.
            let op = stamp(1, [300.0, 300.0, 400.0, 400.0], asset);
            let (output, report) = document.stamp_image(&op).unwrap();
            assert_eq!(report.visible_in_render, Some(true), "{report:#?}");
            assert_eq!(report.format, format);
            assert_eq!(report.asset_bytes, bytes.len());
            assert_eq!(
                report.asset_sha256,
                crate::PdfRevision::of(bytes).content_hash
            );
            assert!(!report.digital_signature && report.note.contains("not a cryptographic"));
            let [left, bottom, right, top] = report.placed_bounds;
            assert!((left - 300.0).abs() < 0.5 && (right - 400.0).abs() < 0.5);
            assert!((bottom - 325.0).abs() < 0.5 && (top - 375.0).abs() < 0.5);
            let images = output.images(1).unwrap();
            assert_eq!(images.len(), 1, "{images:?}");
            assert_eq!(images[0].filters, [filter]);
            assert_eq!(
                (images[0].width_px, images[0].height_px),
                (report.width_px, report.height_px)
            );
            // Its left half's colour on the left of the rect, as displayed.
            let shown = raster(&output, 1, 612);
            let left_pixel = shown.get_pixel(320, 792 - 350).0;
            let right_pixel = shown.get_pixel(380, 792 - 350).0;
            assert_ne!(left_pixel, right_pixel);
            assert!(
                left_pixel[if format == "png" { 2 } else { 0 }] > 120,
                "{left_pixel:?}"
            );
            let receipt = apply(&document, vec![PdfOperation::StampImage(op)]);
            assert!(receipt.verification.passed, "{receipt:#?}");
        }
    }

    /// A JPEG whose EXIF orientation says "turn 90 degrees clockwise" (tag
    /// 6, how a phone stores a portrait photo) is placed as the camera held
    /// it: decoded, turned and embedded as pixels, its stored left half on
    /// top. An upright JPEG stays `DCTDecode`
    /// (`a_png_and_a_jpeg_stamp_show_inside_their_rect`).
    #[test]
    fn a_jpeg_turned_by_its_exif_orientation_is_placed_as_displayed() {
        let stored = image::RgbImage::from_fn(64, 32, |x, _| {
            image::Rgb(if x < 32 { [200, 30, 30] } else { [30, 30, 200] })
        });
        let plain = encode(
            image::DynamicImage::ImageRgb8(stored),
            image::ImageFormat::Jpeg,
        );
        // APP1 Exif, a big-endian TIFF with one IFD entry: Orientation
        // (0x0112), SHORT, count 1, value 6.
        let app1: [u8; 36] = [
            0xFF, 0xE1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0, 0, b'M', b'M', 0x00, 0x2A, 0, 0, 0,
            8, 0x00, 0x01, 0x01, 0x12, 0x00, 0x03, 0, 0, 0, 1, 0x00, 0x06, 0, 0, 0, 0, 0, 0,
        ];
        let turned = [&plain[..2], &app1[..], &plain[2..]].concat();
        let Some(document) = open_with(
            crate::test_support::text_pdf("Stamp probe", "Signature:"),
            &[("portrait.jpg", turned)],
        ) else {
            return;
        };
        let (output, report) = document
            .stamp_image(&stamp(1, [300.0, 300.0, 400.0, 400.0], "portrait.jpg"))
            .unwrap();
        assert_eq!(report.format, "jpeg");
        assert_eq!((report.width_px, report.height_px), (32, 64), "{report:#?}");
        // 1:2 as displayed, fitted into 100 x 100 points: 50 wide, centred.
        let [left, bottom, right, top] = report.placed_bounds;
        assert!((left - 325.0).abs() < 0.5 && (right - 375.0).abs() < 0.5);
        assert!((bottom - 300.0).abs() < 0.5 && (top - 400.0).abs() < 0.5);
        let images = output.images(1).unwrap();
        assert_eq!(images[0].filters, ["FlateDecode"], "{images:?}");
        assert_eq!((images[0].width_px, images[0].height_px), (32, 64));
        let shown = raster(&output, 1, 612);
        let upper = shown.get_pixel(350, 792 - 380).0;
        let lower = shown.get_pixel(350, 792 - 320).0;
        assert!(upper[0] > 150 && upper[2] < 100, "red on top: {upper:?}");
        assert!(lower[2] > 150 && lower[0] < 100, "blue below: {lower:?}");
        let receipt = apply(
            &document,
            vec![PdfOperation::StampImage(stamp(
                1,
                [300.0, 300.0, 400.0, 400.0],
                "portrait.jpg",
            ))],
        );
        assert!(receipt.verification.passed, "{receipt:#?}");
    }

    /// Without `preserve_aspect` the image fills the rect.
    #[test]
    fn a_stamp_without_preserve_aspect_fills_its_rect() {
        let Some(document) = open_with(
            crate::test_support::text_pdf("Stamp probe", "Body"),
            &[(REPRESENTATIVE_ASSET, representative_png())],
        ) else {
            return;
        };
        let (_, report) = document
            .stamp_image(&StampImageOp {
                preserve_aspect: false,
                ..stamp(1, [300.0, 300.0, 400.0, 400.0], REPRESENTATIVE_ASSET)
            })
            .unwrap();
        let [left, bottom, right, top] = report.placed_bounds;
        assert!((left - 300.0).abs() < 0.5 && (bottom - 300.0).abs() < 0.5);
        assert!((right - 400.0).abs() < 0.5 && (top - 400.0).abs() < 0.5);
    }

    /// On a page shown turned by `/Rotate 90`, the image stays upright as
    /// displayed: its dark-blue left half is on the left of the render.
    #[test]
    fn a_stamp_on_a_turned_page_shows_upright() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate 90 >>".to_string(),
        ]);
        let Some(document) = open_with(bytes, &[(REPRESENTATIVE_ASSET, representative_png())])
        else {
            return;
        };
        // In user space the rect is 40 wide and 80 tall: 80 x 40 as shown.
        let (output, report) = document
            .stamp_image(&stamp(
                1,
                [100.0, 100.0, 140.0, 180.0],
                REPRESENTATIVE_ASSET,
            ))
            .unwrap();
        assert_eq!(report.visible_in_render, Some(true));
        let shown = raster(&output, 1, 792);
        let mut blue = Vec::new();
        let mut orange = Vec::new();
        for (x, y, pixel) in shown.enumerate_pixels() {
            match pixel.0 {
                [r, _, b] if b > 120 && r < 60 => blue.push((x, y)),
                [r, _, b] if r > 200 && b < 60 => orange.push((x, y)),
                _ => {}
            }
        }
        let mean_x = |points: &[(u32, u32)]| {
            points.iter().map(|(x, _)| *x as f64).sum::<f64>() / points.len() as f64
        };
        assert!(!blue.is_empty() && !orange.is_empty());
        assert!(
            mean_x(&blue) + 20.0 < mean_x(&orange),
            "blue left of orange"
        );
        let rows = |points: &[(u32, u32)]| {
            points.iter().map(|(_, y)| *y).max().unwrap()
                - points.iter().map(|(_, y)| *y).min().unwrap()
        };
        let columns = |points: &[(u32, u32)]| {
            points.iter().map(|(x, _)| *x).max().unwrap()
                - points.iter().map(|(x, _)| *x).min().unwrap()
        };
        // Each half is as wide as it is tall (20 x 20 pixels of a 40 x 20
        // image), so neither is squashed.
        assert!(
            columns(&blue).abs_diff(rows(&blue)) <= 2,
            "{} {}",
            columns(&blue),
            rows(&blue)
        );
    }

    /// Bytes GlassPDF will not place are refused before any decode, with
    /// nothing written: a GIF, text, a PNG whose header claims 30
    /// megapixels (a decompression bomb: a few kilobytes on disk), an asset
    /// over the byte limit, and any asset when the host resolves none.
    #[test]
    fn a_gif_a_bomb_an_oversized_or_unresolved_asset_is_refused() {
        let bomb = {
            let blank = image::GrayImage::from_pixel(6000, 5000, image::Luma([255]));
            encode(
                image::DynamicImage::ImageLuma8(blank),
                image::ImageFormat::Png,
            )
        };
        assert!(bomb.len() < 1024 * 1024, "{} bytes", bomb.len());
        let mut oversized = representative_png();
        oversized.resize(PdfLimits::CURRENT.max_image_bytes + 1, 0);
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
        let Some(document) = open_with(
            crate::test_support::text_pdf("Stamp probe", "Body"),
            &[
                ("bomb.png", bomb),
                ("anim.gif", gif),
                ("notes.txt", b"not an image".to_vec()),
                ("huge.png", oversized),
                (REPRESENTATIVE_ASSET, representative_png()),
            ],
        ) else {
            return;
        };
        for (asset, kind, named) in [
            ("anim.gif", PdfErrorKind::Unsupported, "is a GIF"),
            ("notes.txt", PdfErrorKind::Unsupported, "PNG or JPEG only"),
            ("bomb.png", PdfErrorKind::LimitExceeded, "30000000 pixels"),
            ("huge.png", PdfErrorKind::LimitExceeded, "is over"),
            ("absent.png", PdfErrorKind::Io, "no asset named"),
        ] {
            let error = document
                .stamp_image(&stamp(1, [100.0, 100.0, 200.0, 200.0], asset))
                .unwrap_err();
            assert_eq!(error.kind, kind, "{asset}: {error}");
            assert!(error.message.contains(named), "{asset}: {error}");
        }
        // The core refuses what a host lets through past the limit, too.
        struct Careless;
        impl PdfHooks for Careless {
            fn resolve_asset(&self, _: &str, max_bytes: usize) -> Result<Vec<u8>, PdfError> {
                Ok(vec![0; max_bytes + 1])
            }
        }
        let careless = PdfDocument::open_with_hooks(
            document.bytes().unwrap().into_owned(),
            Arc::new(Careless),
        )
        .unwrap();
        let error = careless
            .stamp_image(&stamp(1, [100.0, 100.0, 200.0, 200.0], "any.png"))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.contains("limits.max_image_bytes"), "{error}");
        // The default hooks resolve nothing.
        let plain = PdfDocument::open(document.bytes().unwrap().into_owned()).unwrap();
        let error = plain
            .stamp_image(&stamp(
                1,
                [100.0, 100.0, 200.0, 200.0],
                REPRESENTATIVE_ASSET,
            ))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(
            error.message.contains("resolves no image assets"),
            "{error}"
        );
        for rect in [[200.0, 100.0, 100.0, 200.0], [0.0, 0.0, f32::NAN, 10.0]] {
            let error = document
                .stamp_image(&stamp(1, rect, REPRESENTATIVE_ASSET))
                .unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        }
        // A rect off the Letter page's visible box, beyond it or before
        // it, would embed an image no viewer shows: refused, not placed.
        for rect in [
            [5000.0, 5000.0, 5100.0, 5100.0],
            [-200.0, -200.0, -100.0, -100.0],
            [612.0, 100.0, 700.0, 200.0],
        ] {
            let error = document
                .stamp_image(&stamp(1, rect, REPRESENTATIVE_ASSET))
                .unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(
                error.message.contains("outside the page's visible box"),
                "{error}"
            );
        }
        // Partly on the page is placed: the part inside shows.
        let (_, partly) = document
            .stamp_image(&stamp(
                1,
                [580.0, 100.0, 660.0, 140.0],
                REPRESENTATIVE_ASSET,
            ))
            .unwrap();
        assert_eq!(partly.visible_in_render, Some(true), "{partly:#?}");
        let error = document
            .stamp_image(&stamp(
                2,
                [100.0, 100.0, 200.0, 200.0],
                REPRESENTATIVE_ASSET,
            ))
            .unwrap_err();
        assert!(error.message.contains("out of range"), "{error}");
    }

    /// A write the document forbids reads no asset: the signature and
    /// permission checks come before the host is asked, so a refused stamp
    /// never touches the host's files. Both write nothing.
    #[test]
    fn a_refused_stamp_never_asks_the_host_for_its_asset() {
        struct Counting(std::sync::atomic::AtomicUsize);
        impl PdfHooks for Counting {
            fn resolve_asset(&self, _: &str, _: usize) -> Result<Vec<u8>, PdfError> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(representative_png())
            }
        }
        for (name, kind) in [
            ("signature-value.pdf", PdfErrorKind::SignedRewriteRefused),
            (
                "encrypted-no-changes.pdf",
                PdfErrorKind::EncryptedRewriteRefused,
            ),
        ] {
            let hooks = Arc::new(Counting(Default::default()));
            let Some(document) = pdfium_or_skip(
                PdfDocument::open_with_hooks(generated(name), hooks.clone()),
                "open",
            ) else {
                return;
            };
            let error = document
                .stamp_image(&stamp(1, [10.0, 10.0, 50.0, 30.0], "logo.png"))
                .unwrap_err();
            assert_eq!(error.kind, kind, "{name}: {error}");
            assert_eq!(
                hooks.0.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "{name}: the host was asked for the asset"
            );
            assert_eq!(document.bytes().unwrap(), generated(name).as_slice());
        }
    }

    /// A white image on a white page places fine and shows nothing: the
    /// receipt says so instead of passing.
    #[test]
    fn an_image_the_colour_of_the_page_is_reported_not_visible() {
        let white = encode(
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                20,
                20,
                image::Rgb([255, 255, 255]),
            )),
            image::ImageFormat::Png,
        );
        let Some(document) = open_with(
            crate::test_support::text_pdf("Stamp probe", "Body"),
            &[("white.png", white)],
        ) else {
            return;
        };
        let receipt = apply(
            &document,
            vec![PdfOperation::StampImage(stamp(
                1,
                [300.0, 300.0, 400.0, 400.0],
                "white.png",
            ))],
        );
        assert_eq!(
            receipt.verification.stamps_not_visible,
            ["image white.png on page 1"]
        );
        assert!(!receipt.verification.passed);
    }

    /// A stamp over existing text lists that text: it stays in the file.
    #[test]
    fn a_stamp_over_text_lists_the_text_it_covers() {
        let Some(document) = open_with(
            generated("long.pdf"),
            &[(REPRESENTATIVE_ASSET, representative_png())],
        ) else {
            return;
        };
        let line = document.page_content(1).unwrap().text_spans[0].clone();
        let (output, report) = document
            .stamp_image(&stamp(1, line.bbox, REPRESENTATIVE_ASSET))
            .unwrap();
        assert!(
            report
                .covered_text
                .iter()
                .any(|text| text.contains("Long fixture")),
            "{report:#?}"
        );
        assert!(!report.content_removal_performed);
        assert!(output
            .plain_text()
            .unwrap()
            .contains("Long fixture page 001"));
    }
}
