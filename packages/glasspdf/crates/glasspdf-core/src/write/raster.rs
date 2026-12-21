use super::*;

/// Minimum pixels whose colour must move for an annotation to count as
/// drawn, and how far any one RGB channel must move. A yellow highlight over
/// white shifts blue by ~200 and luma by ~30, so this is a channel test, not
/// the luma test `fill_form` uses.
pub(super) const MIN_COLOR_PIXELS: usize = 6;
pub(super) const COLOR_DELTA: u8 = 48;
/// Whether enough pixels changed colour between two same-size RGB crops.
pub(super) fn color_changed(before: &[[u8; 3]], now: &[[u8; 3]]) -> bool {
    !before.is_empty()
        && before.len() == now.len()
        && changed_pixels(before, now) >= MIN_COLOR_PIXELS
}

/// Pixels whose colour moved by at least `COLOR_DELTA` in any channel.
pub(super) fn changed_pixels(before: &[[u8; 3]], now: &[[u8; 3]]) -> usize {
    before
        .iter()
        .zip(now)
        .filter(|(was, is)| {
            was.iter()
                .zip(is.iter())
                .any(|(a, b)| a.abs_diff(*b) >= COLOR_DELTA)
        })
        .count()
}

/// Minimum number of pixels that must darken for a fill to count as drawn.
/// A single 9pt glyph at the verify resolution covers far more than this;
/// the floor exists so anti-aliasing jitter on a border cannot pass.
const MIN_INK_PIXELS: usize = 6;

/// How much darker a pixel must get to count as new ink.
const INK_DELTA: u8 = 48;

/// Grayscale pixels of one widget rectangle, rendered with form data.
/// `rect` is `[left, bottom, right, top]` in PDF points, bottom-left origin.
/// Luma is derived from the same RGB crop the annotation check uses, with
/// the `image` crate's own conversion, so `fill_form`'s ink test is
/// unchanged by that generalization. Each call is one page render, so
/// `hooks` is asked first.
pub(super) fn rect_pixels(
    document: &PdfiumDocument<'_>,
    index: PdfPageIndex,
    rect: [f32; 4],
    hooks: &dyn PdfHooks,
) -> Result<Vec<u8>, PdfError> {
    use image::Pixel as _;
    crate::hooks::check_cancelled(hooks)?;
    Ok(rect_rgb_pixels(document, index, rect)?
        .into_iter()
        .map(|rgb| image::Rgb(rgb).to_luma().0[0])
        .collect())
}

/// RGB pixels of one rectangle, rendered with annotations and form data.
/// `rect` is `[left, bottom, right, top]` in PDF points, bottom-left origin.
pub(super) fn rect_rgb_pixels(
    document: &PdfiumDocument<'_>,
    index: PdfPageIndex,
    rect: [f32; 4],
) -> Result<Vec<[u8; 3]>, PdfError> {
    Ok(PageRaster::render(document, index)?
        .map(|raster| raster.crop(rect))
        .unwrap_or_default())
}

/// RGB crops of several rectangles, rendering each page once: `targets` in
/// request order, `None` for a target that needs no crop (an empty result).
/// One raster is live at a time, so N rects on a page cost one render, not N.
/// `hooks` is asked before each page's render, so a Stop ends the walk
/// between renders like any other page walk.
pub(super) fn crop_rects(
    document: &PdfiumDocument<'_>,
    targets: &[Option<(PdfPageIndex, [f32; 4])>],
    hooks: &dyn PdfHooks,
) -> Result<Vec<Vec<[u8; 3]>>, PdfError> {
    let mut crops = vec![Vec::new(); targets.len()];
    let mut pages = targets
        .iter()
        .filter_map(|target| target.map(|(index, _)| index))
        .collect::<Vec<_>>();
    pages.sort_unstable();
    pages.dedup();
    for page in pages {
        crate::hooks::check_cancelled(hooks)?;
        let Some(raster) = PageRaster::render(document, page)? else {
            continue;
        };
        for (crop, target) in crops.iter_mut().zip(targets) {
            if let Some((index, rect)) = target {
                if *index == page {
                    *crop = raster.crop(*rect);
                }
            }
        }
    }
    Ok(crops)
}

/// The render every verification crop reads: the verification width, with
/// annotations and form data.
pub(super) fn verify_render_config() -> PdfRenderConfig {
    PdfRenderConfig::new()
        .set_target_width(VERIFY_RENDER_WIDTH_PX)
        .render_form_data(true)
}

/// One page rendered with [`verify_render_config`], ready to crop in PDF
/// points.
struct PageRaster<'a> {
    image: image::RgbImage,
    /// Kept for its display matrix: a crop maps points to pixels through
    /// the page and config the render used (PDFium's `FPDF_PageToDevice`),
    /// so `/Rotate` and a page box away from the origin crop the pixels the
    /// rect actually covers.
    page: PdfPage<'a>,
    config: PdfRenderConfig,
}

impl<'a> PageRaster<'a> {
    /// `None` for a page with no area.
    fn render(
        document: &PdfiumDocument<'a>,
        index: PdfPageIndex,
    ) -> Result<Option<Self>, PdfError> {
        let page = document.pages().get(index).map_err(|error| {
            PdfError::backend(format!("Could not open page {}: {error}", index + 1))
        })?;
        let page_width = page.width().value;
        let page_height = page.height().value;
        if page_width <= 0.0 || page_height <= 0.0 {
            return Ok(None);
        }
        super::pdfium::check_render_budget(
            index as usize + 1,
            page_width,
            page_height,
            VERIFY_RENDER_WIDTH_PX as u32,
            VERIFY_RENDER_REMEDY,
        )?;
        let config = verify_render_config();
        let image = page
            .render_with_config(&config)
            .map_err(|error| {
                PdfError::backend(format!("Could not render page {}: {error}", index + 1))
            })?
            .as_image()
            .map_err(|error| {
                PdfError::backend(format!("Could not decode the rendered page: {error}"))
            })?
            .into_rgb8();
        Ok(Some(Self {
            image,
            page,
            config,
        }))
    }

    /// Pixels inside `rect` (`[left, bottom, right, top]` in the page's own
    /// user space, where annotation rects and text spans live), row-major
    /// from the top of the rendered image; empty when the rect has no area
    /// on the page or PDFium cannot map it.
    fn crop(&self, rect: [f32; 4]) -> Vec<[u8; 3]> {
        let Some((x0, y0, x1, y1)) = self.pixel_box(rect) else {
            return Vec::new();
        };
        let mut pixels = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                pixels.push(self.image.get_pixel(x, y).0);
            }
        }
        pixels
    }

    /// The pixels `rect` covers, `(x0, y0, x1, y1)` with the ends
    /// exclusive, clamped to the image; `None` when it covers none or
    /// PDFium cannot map it. Page rotations are quarter turns, so the two
    /// corners bound the box.
    fn pixel_box(&self, rect: [f32; 4]) -> Option<(u32, u32, u32, u32)> {
        let image = &self.image;
        let [left, bottom, right, top] = rect;
        let device = |x: f32, y: f32| {
            self.page
                .points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &self.config)
                .ok()
        };
        let ((ax, ay), (bx, by)) = (device(left, bottom)?, device(right, top)?);
        let clamp = |value: i32, limit: u32| value.clamp(0, limit as i32) as u32;
        let (x0, x1) = (
            clamp(ax.min(bx), image.width()),
            clamp(ax.max(bx), image.width()),
        );
        let (y0, y1) = (
            clamp(ay.min(by), image.height()),
            clamp(ay.max(by), image.height()),
        );
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }
}

/// Pixels an allowed region is widened by on every side before the
/// redaction render check ignores it: the fill's anti-aliased edge and a
/// removed glyph's edge reach one pixel past their rects at the
/// verification width.
const REDACTION_EDGE_PX: u32 = 2;

/// What one page's redaction render check measured.
pub(super) struct RedactionRaster {
    /// Pixels outside every allowed region that moved by at least
    /// [`COLOR_DELTA`] in any channel.
    pub(super) changed_outside: usize,
    /// Per fill, in order: the pixels inside it (its edge pixels left out)
    /// within [`COLOR_DELTA`] of its colour in every channel, and all the
    /// pixels inside it. `(0, 0)` for a fill that covers no whole pixel.
    pub(super) fills: Vec<(usize, usize)>,
}

/// Page `index` of `before` and of `after`, rendered at the verification
/// width, compared for a redaction: the pixels outside every rect in
/// `allowed` (each widened by [`REDACTION_EDGE_PX`]) that changed, and how
/// much of each `fills` rect renders in its colour in `after`. `None` when
/// either page has no area or the two render at different sizes.
pub(super) fn redaction_raster(
    before: &PdfiumDocument<'_>,
    after: &PdfiumDocument<'_>,
    index: PdfPageIndex,
    allowed: &[[f32; 4]],
    fills: &[([f32; 4], [u8; 3])],
) -> Result<Option<RedactionRaster>, PdfError> {
    let (Some(was), Some(is)) = (
        PageRaster::render(before, index)?,
        PageRaster::render(after, index)?,
    ) else {
        return Ok(None);
    };
    if was.image.dimensions() != is.image.dimensions() {
        return Ok(None);
    }
    let (width, height) = is.image.dimensions();
    // One mask per page, so the pixel pass costs the same however many
    // regions are allowed.
    let mut allowed_pixels = vec![false; width as usize * height as usize];
    for (x0, y0, x1, y1) in allowed.iter().filter_map(|rect| is.pixel_box(*rect)) {
        let (x0, x1) = (
            x0.saturating_sub(REDACTION_EDGE_PX) as usize,
            (x1 + REDACTION_EDGE_PX).min(width) as usize,
        );
        for y in y0.saturating_sub(REDACTION_EDGE_PX)..(y1 + REDACTION_EDGE_PX).min(height) {
            let row = y as usize * width as usize;
            allowed_pixels[row + x0..row + x1].fill(true);
        }
    }
    let mut changed_outside = 0;
    for (x, y, pixel) in is.image.enumerate_pixels() {
        if allowed_pixels[y as usize * width as usize + x as usize] {
            continue;
        }
        let was = was.image.get_pixel(x, y);
        if was
            .0
            .iter()
            .zip(pixel.0)
            .any(|(a, b)| a.abs_diff(b) >= COLOR_DELTA)
        {
            changed_outside += 1;
        }
    }
    let fills = fills
        .iter()
        .map(|(rect, color)| {
            let Some((x0, y0, x1, y1)) = is.pixel_box(*rect) else {
                return (0, 0);
            };
            // The edge pixels are anti-aliased against what lies outside.
            let (x0, y0) = (x0 + 1, y0 + 1);
            let (x1, y1) = (x1.saturating_sub(1), y1.saturating_sub(1));
            let (mut matching, mut total) = (0, 0);
            for y in y0..y1.max(y0) {
                for x in x0..x1.max(x0) {
                    total += 1;
                    let pixel = is.image.get_pixel(x, y);
                    if pixel
                        .0
                        .iter()
                        .zip(color)
                        .all(|(a, b)| a.abs_diff(*b) < COLOR_DELTA)
                    {
                        matching += 1;
                    }
                }
            }
            (matching, total)
        })
        .collect();
    Ok(Some(RedactionRaster {
        changed_outside,
        fills,
    }))
}

/// Page `index` of `before` and of `after`, each rendered at the
/// verification width with annotations and form data, compared pixel by
/// pixel: how many pixels got lighter by at least [`COLOR_DELTA`] in any
/// channel (ink `after` lacks) and how many got darker (ink it adds).
/// `None` when either page has no area or the two render at different
/// sizes, so no pixel pairs with another. Two rasters are live at once.
pub(super) fn page_ink_moved(
    before: &PdfiumDocument<'_>,
    after: &PdfiumDocument<'_>,
    index: PdfPageIndex,
) -> Result<Option<(usize, usize)>, PdfError> {
    let (Some(was), Some(is)) = (
        PageRaster::render(before, index)?,
        PageRaster::render(after, index)?,
    ) else {
        return Ok(None);
    };
    if was.image.dimensions() != is.image.dimensions() {
        return Ok(None);
    }
    let (mut lost, mut gained) = (0, 0);
    for (was, is) in was.image.pixels().zip(is.image.pixels()) {
        let channels = || was.0.iter().zip(is.0);
        if channels().any(|(a, b)| b.saturating_sub(*a) >= COLOR_DELTA) {
            lost += 1;
        }
        if channels().any(|(a, b)| a.saturating_sub(b) >= COLOR_DELTA) {
            gained += 1;
        }
    }
    Ok(Some((lost, gained)))
}

/// Whether `now` has meaningfully more ink than `before` at the same
/// pixels. Same-size crops of the same rectangle at the same resolution.
pub(super) fn ink_added(before: &[u8], now: &[u8]) -> bool {
    if before.is_empty() || before.len() != now.len() {
        return false;
    }
    before
        .iter()
        .zip(now)
        .filter(|(was, is)| was.saturating_sub(**is) >= INK_DELTA)
        .count()
        >= MIN_INK_PIXELS
}
