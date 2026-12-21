//! Deck PDF export (the banker PDF): GlassSlides' own preview, printed.
//!
//! Each slide's SVG, exactly as the reader shows it, becomes one page of a
//! single HTML document whose `@page` is the slide size, and the pinned
//! headless Chromium prints that document (`crate::headless::print_to_pdf`).
//! The PDF therefore matches the preview the analyst approved; it is not
//! PowerPoint's rendering, and its fidelity label says so
//! (`glassslides_preview`). The core cannot print, so this lives in the host,
//! and the host, not the core's capability flags, reports it.
//!
//! Three gates run before anything is written:
//! - Gaps. An object the PDF does not show as the deck has it (a dashed
//!   placeholder box for a retained object, undrawn master or layout
//!   artwork, an object with no position, text a bundled face has no glyph
//!   for) refuses the export unless the caller allows gaps, and then the
//!   receipt lists each. Text the preview draws overflowing its box, or lays
//!   out without measuring, prints as the preview shows it and is not a gap;
//!   like the preview, the page edge clips what overflows the slide. The
//!   receipt lists each object whose text overflows its box.
//! - The N1 layout check. Every slide's measured text lines go through the
//!   browser-engine oracle (`glass_slides_oracle`); a slide whose lines the
//!   browser lays out wider or narrower than the preview measured refuses
//!   the export, and so does one whose lines the browser could not check
//!   (it failed, timed out or gave an answer that cannot be read). Only a
//!   slide with no measured text is recorded as `stale`, never as
//!   agreement.
//! - The printed file. PDFium reopens the bytes Chromium returned: one page
//!   per slide, each the slide's size within `PAGE_SIZE_TOLERANCE_PT`, and
//!   selectable text on every page whose slide draws text.
//!
//! With no browser ready the export says the renderer is unavailable and
//! writes nothing: while the pinned browser's one-time download waits for
//! the user's yes it says that, and once the download has started it says
//! so and asks the user to export again shortly. The PDF goes to
//! the next free `.pdf` sibling of the deck (`deck.pdf`, then `deck_v02.pdf`,
//! ...), never over an existing file. It takes the deck's `_vNN` sequence, so
//! a second print of `deck_v02.pptx` is `deck_v03.pdf`, the name a later deck
//! version's print would have; the receipt names the deck printed
//! (`source_path`) and its revision.
use crate::glass_slides::{
    slide_face_css, SlideFaceEmbedding, SlideShape, SlideTextFitStatus, SlidesDocument,
    SlidesOpaqueKind, SlidesRevision,
};
use crate::glass_slides_oracle::{self, OracleInput, SlidesOracleReport, SlidesOracleStatus};
use crate::headless::{chromium, ChromiumStatus, HeadlessError};
use serde::Serialize;
use std::path::Path;

/// What the PDF is a rendering of: GlassSlides' preview, not PowerPoint's.
pub const FIDELITY: &str = "glassslides_preview";

/// How far, in points, a printed page's width or height may differ from the
/// slide's. Chromium rounds the `@page` size to its own units.
pub const PAGE_SIZE_TOLERANCE_PT: f64 = 0.5;

/// How many gaps a refusal names before it counts the rest.
const REFUSAL_NAMES: usize = 8;

/// Why an object will not appear in the PDF as the deck has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlidesPdfGapKind {
    /// A retained object with no preview image, printed as a dashed
    /// placeholder box carrying its name.
    RetainedBox,
    /// A retained object in the layout or master artwork, left undrawn.
    UndrawnArtwork,
    /// An object with no resolved position, left undrawn.
    Unplaced,
    /// Text a bundled face has no glyph for: the browser prints it in a
    /// fallback face, or not at all.
    UnmeasuredGlyphs,
}

/// One object of a slide the PDF does not show as the deck has it. Missing
/// glyphs are found in the slide's own text objects only: table cells and
/// group or chart members report no text fit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlidesPdfGap {
    pub slide_index: usize,
    /// The object's id within its part: the slide's, or for
    /// `undrawn_artwork` the layout's or master's.
    pub shape_id: String,
    pub name: String,
    pub kind: SlidesPdfGapKind,
    /// What the retained object is, for `retained_box` and
    /// `undrawn_artwork`.
    pub opaque_kind: Option<SlidesOpaqueKind>,
}

/// A slide object whose text the preview lays out past its box, at the
/// stored autofit scale (`SlideTextFitStatus::Overflow`). It prints as the
/// preview draws it, the page edge clipping what passes the slide, so it is
/// not a gap and never refuses the export.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlidesPdfOverflow {
    pub slide_index: usize,
    pub shape_id: String,
    pub name: String,
}

/// A warning the preview gives about what it draws differently from the
/// deck, such as a table style it does not apply, and the slides it is on.
/// The PDF has the same differences.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlidesPdfWarning {
    pub warning: String,
    pub slide_indices: Vec<usize>,
}

/// What PDFium read back from the printed bytes before they were written.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlidesPdfVerification {
    pub pages: usize,
    /// The largest difference between a page's width or height and the
    /// slide's, in points.
    pub max_page_size_delta_pt: f64,
    pub page_size_tolerance_pt: f64,
    /// Pages whose slide draws text, each of which has selectable text.
    pub pages_with_text: usize,
}

/// The receipt for a written deck PDF.
#[derive(Debug, Clone, Serialize)]
pub struct SlidesPdfExport {
    /// The PDF written, a new file beside the deck.
    pub path: String,
    /// The deck printed. Its `_vNN` need not match the PDF's: both share
    /// one sequence of names.
    pub source_path: String,
    /// The deck revision printed.
    pub source_revision: SlidesRevision,
    /// Always `glassslides_preview`: the PDF is the preview, not PowerPoint.
    pub fidelity: String,
    /// The pinned Chromium revision GlassWork prints with.
    pub chromium_revision: u32,
    /// Where the browser came from (`pinned-download` or `env-override`).
    pub chromium_source: String,
    pub page_width_pt: f64,
    pub page_height_pt: f64,
    /// Every gap the caller allowed; empty when there were none.
    pub gaps: Vec<SlidesPdfGap>,
    /// Every slide object whose text overflows its box, as printed.
    pub overflowing_text: Vec<SlidesPdfOverflow>,
    /// Every warning the preview gives for the printed slides, once each,
    /// in the order first given.
    pub preview_warnings: Vec<SlidesPdfWarning>,
    /// The N1 layout check of each slide, in order: `agree`, or `stale` for
    /// a slide with no measured text. A `disagree`, or a `stale` for a slide
    /// with measured text (the check could not run), refuses the export.
    pub layout_checks: Vec<SlidesOracleReport>,
    pub verification: SlidesPdfVerification,
}

/// The browser an export prints with, so tests reach every gate without one.
pub trait PdfBrowser {
    /// The browser, resolved. May ask for, or start, its one-time download.
    fn status(&self) -> ChromiumStatus;
    /// The N1 check of one slide, in the browser `ready` resolved.
    fn check_layout(&self, input: OracleInput, ready: &ChromiumStatus) -> SlidesOracleReport;
    fn print(&self, html: String) -> Result<Vec<u8>, HeadlessError>;
    /// True when `status` starts the one-time browser download once the user
    /// allows it, so a browser that is not ready yet, and not waiting for that
    /// yes (`ConsentNeeded`), is already on its way.
    fn downloads_on_demand(&self) -> bool {
        false
    }
}

/// The hardened shared worker (`crate::headless`) on the pinned Chromium.
/// Exporting is an explicit first need, so it asks for the download (and
/// starts it once the user allows it), as a chart does; until it lands the
/// export is refused.
pub struct PinnedChromium;

impl PdfBrowser for PinnedChromium {
    fn status(&self) -> ChromiumStatus {
        chromium::resolve(true)
    }

    fn check_layout(&self, input: OracleInput, ready: &ChromiumStatus) -> SlidesOracleReport {
        glass_slides_oracle::check(input, || ready.clone())
    }

    fn print(&self, html: String) -> Result<Vec<u8>, HeadlessError> {
        crate::headless::print_to_pdf(html)
    }

    fn downloads_on_demand(&self) -> bool {
        true
    }
}

/// The refusal when no browser is ready. A browser that downloads on demand
/// and is not waiting for the user's yes has started its one-time download
/// by now (`chromium::resolve(true)`), so the refusal says so and ends with
/// what to do; `ConsentNeeded` falls through to its own detail.
fn renderer_unavailable(status: &ChromiumStatus, downloading: bool) -> String {
    match status {
        ChromiumStatus::NotInstalled {
            revision,
            approx_mb,
        }
        | ChromiumStatus::Downloading {
            revision,
            approx_mb,
        } if downloading => format!(
            "The PDF renderer is unavailable: GlassWork is downloading Chromium revision \
             {revision} (~{approx_mb} MB), once for this computer. Nothing was written. \
             Export again in a minute."
        ),
        _ => format!(
            "The PDF renderer is unavailable: {} Nothing was written.",
            status.detail()
        ),
    }
}

/// The print document and what it does not show as the deck has it.
#[derive(Debug)]
pub(crate) struct Composed {
    pub(crate) html: String,
    pub(crate) gaps: Vec<SlidesPdfGap>,
    pub(crate) overflowing_text: Vec<SlidesPdfOverflow>,
    pub(crate) warnings: Vec<SlidesPdfWarning>,
    /// Whether each slide's SVG draws any text, by slide.
    pub(crate) draws_text: Vec<bool>,
}

/// Print `document` (read from `source`) to the next free `.pdf` sibling of
/// `source`, after the gates in the module docs.
pub fn export(
    document: &SlidesDocument,
    source: &Path,
    allow_gaps: bool,
    browser: &dyn PdfBrowser,
) -> Result<SlidesPdfExport, String> {
    let descriptor = document.descriptor();
    if descriptor.slides.is_empty() {
        return Err("The presentation has no slides, so there is nothing to export".into());
    }
    let composed = compose(document)?;
    if !allow_gaps && !composed.gaps.is_empty() {
        return Err(gap_refusal(&composed.gaps));
    }
    let ready = browser.status();
    let ChromiumStatus::Ready {
        source: chromium_source,
        ..
    } = &ready
    else {
        return Err(renderer_unavailable(&ready, browser.downloads_on_demand()));
    };
    let mut layout_checks = Vec::with_capacity(descriptor.slides.len());
    for slide_index in 0..descriptor.slides.len() {
        let input = glass_slides_oracle::prepare(document, slide_index)?;
        let measured = input.has_lines();
        let report = browser.check_layout(input, &ready);
        match report.status {
            SlidesOracleStatus::Disagree => {
                return Err(format!(
                    "Slide {} would print differently from the preview: {} Nothing was written.",
                    slide_index + 1,
                    report.detail
                ))
            }
            SlidesOracleStatus::Stale if measured => {
                return Err(format!(
                    "Slide {}'s layout could not be checked: {} Nothing was written.",
                    slide_index + 1,
                    report.detail
                ))
            }
            SlidesOracleStatus::Agree | SlidesOracleStatus::Stale => {}
        }
        layout_checks.push(report);
    }
    let pdf = browser.print(composed.html).map_err(|error| match error {
        HeadlessError::Unavailable(status) => format!(
            "The PDF renderer is unavailable: {} Nothing was written.",
            status.detail()
        ),
        error => format!("Printing the deck failed: {error}. Nothing was written."),
    })?;
    let verification = verify(
        &pdf,
        descriptor.width,
        descriptor.height,
        &composed.draws_text,
    )?;
    let (path, ()) = crate::storage::artifact_versions::publish_artifact_with(
        &source.with_extension("pdf"),
        crate::storage::artifact_versions::ArtifactPublication::NewVersion,
        |staging| std::fs::write(staging, &pdf).map_err(|error| error.to_string()),
    )?;
    Ok(SlidesPdfExport {
        path: path.to_string_lossy().into_owned(),
        source_path: source.to_string_lossy().into_owned(),
        source_revision: document.revision().clone(),
        fidelity: FIDELITY.to_string(),
        chromium_revision: chromium::PINNED_REVISION,
        chromium_source: chromium_source.to_string(),
        page_width_pt: descriptor.width,
        page_height_pt: descriptor.height,
        gaps: composed.gaps,
        overflowing_text: composed.overflowing_text,
        preview_warnings: composed.warnings,
        layout_checks,
        verification,
    })
}

/// Render every slide as the reader shows it and compose the print
/// document: one `<section>` per slide holding its SVG, the bundled faces
/// once, and an `@page` of the slide's size in points with no margin.
pub(crate) fn compose(document: &SlidesDocument) -> Result<Composed, String> {
    let descriptor = document.descriptor();
    let (width, height) = (descriptor.width, descriptor.height);
    let mut faces: Vec<String> = Vec::new();
    let mut pages = String::new();
    let mut gaps = Vec::new();
    let mut overflowing_text = Vec::new();
    let mut warnings: Vec<SlidesPdfWarning> = Vec::new();
    let mut draws_text = Vec::with_capacity(descriptor.slides.len());
    for (slide_index, slide) in descriptor.slides.iter().enumerate() {
        let render = document
            .render_with(slide_index, SlideFaceEmbedding::Referenced)
            .map_err(|error| error.to_string())?;
        for warning in render.warnings {
            match warnings.iter_mut().find(|known| known.warning == warning) {
                Some(known) if !known.slide_indices.contains(&slide_index) => {
                    known.slide_indices.push(slide_index);
                }
                Some(_) => {}
                None => warnings.push(SlidesPdfWarning {
                    warning,
                    slide_indices: vec![slide_index],
                }),
            }
        }
        for face in render.faces {
            if !faces.contains(&face) {
                faces.push(face);
            }
        }
        let mut found = Vec::new();
        for shape in slide
            .artwork_parts
            .iter()
            .flat_map(|part| descriptor.artwork.get(part).into_iter().flatten())
        {
            undrawn(shape, true, &mut found);
        }
        for shape in &slide.shapes {
            undrawn(shape, false, &mut found);
        }
        for fit in &render.text_fit {
            let name = || {
                slide
                    .shapes
                    .iter()
                    .find(|shape| shape.anchor.shape_id == fit.shape_id)
                    .map_or_else(String::new, |shape| shape.name.clone())
            };
            match fit.status {
                SlideTextFitStatus::UnmeasuredGlyphs => found.push((
                    fit.shape_id.clone(),
                    name(),
                    SlidesPdfGapKind::UnmeasuredGlyphs,
                    None,
                )),
                SlideTextFitStatus::Overflow => overflowing_text.push(SlidesPdfOverflow {
                    slide_index,
                    shape_id: fit.shape_id.clone(),
                    name: name(),
                }),
                SlideTextFitStatus::FitsPreview
                | SlideTextFitStatus::ShrunkByAutofit
                | SlideTextFitStatus::UnsupportedLayout => {}
            }
        }
        gaps.extend(
            found
                .into_iter()
                .map(|(shape_id, name, kind, opaque_kind)| SlidesPdfGap {
                    slide_index,
                    shape_id,
                    name,
                    kind,
                    opaque_kind,
                }),
        );
        draws_text.push(render.svg.contains("<text "));
        pages.push_str("<section>");
        pages.push_str(&render.svg);
        pages.push_str("</section>");
    }
    let face_css = faces
        .iter()
        .map(|face| {
            slide_face_css(face)
                .ok_or_else(|| format!("The render names {face}, which is not a bundled face"))
        })
        .collect::<Result<String, String>>()?;
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         @page{{size:{width}pt {height}pt;margin:0}}\
         html,body{{margin:0;padding:0}}\
         section{{width:{width}pt;height:{height}pt;overflow:hidden;break-after:page;\
         print-color-adjust:exact;-webkit-print-color-adjust:exact}}\
         section:last-child{{break-after:auto}}\
         section>svg{{display:block;width:100%;height:100%}}\
         {face_css}</style></head><body>{pages}</body></html>"
    );
    Ok(Composed {
        html,
        gaps,
        overflowing_text,
        warnings,
        draws_text,
    })
}

/// One undrawn or boxed object: id, name, kind and what it retains.
type Found = (String, String, SlidesPdfGapKind, Option<SlidesOpaqueKind>);

/// Each object in `shape` the preview does not draw as the deck has it, by
/// the core render's rules: a group or chart draws its members; artwork
/// leaves retained objects undrawn; an object without a box is not drawn; a
/// picture with a preview draws it; any other retained object is a dashed
/// box. A locked test counts the boxes in the SVG against this.
fn undrawn(shape: &SlideShape, artwork: bool, found: &mut Vec<Found>) {
    let entry = |kind| {
        (
            shape.anchor.shape_id.clone(),
            shape.name.clone(),
            kind,
            shape.opaque_kind,
        )
    };
    if artwork && shape.opaque_kind.is_some() {
        found.push(entry(SlidesPdfGapKind::UndrawnArtwork));
    } else if shape.kind == "group" || shape.kind == "chart" {
        for member in &shape.members {
            undrawn(member, artwork, found);
        }
    } else if shape.rect.is_none() {
        found.push(entry(SlidesPdfGapKind::Unplaced));
    } else if shape.image_data_url.is_none() && shape.table.is_none() && shape.opaque_kind.is_some()
    {
        found.push(entry(SlidesPdfGapKind::RetainedBox));
    }
}

/// The refusal for gaps the caller did not allow, naming the first few.
fn gap_refusal(gaps: &[SlidesPdfGap]) -> String {
    let named: Vec<String> = gaps
        .iter()
        .take(REFUSAL_NAMES)
        .map(|gap| {
            let what = match gap.kind {
                SlidesPdfGapKind::RetainedBox => "would print as a placeholder box",
                SlidesPdfGapKind::UndrawnArtwork => {
                    "is master or layout artwork the preview does not draw"
                }
                SlidesPdfGapKind::Unplaced => "has no position, so it would not print",
                SlidesPdfGapKind::UnmeasuredGlyphs => {
                    "has characters the preview fonts cannot draw"
                }
            };
            format!("slide {}: '{}' {what}", gap.slide_index + 1, gap.name)
        })
        .collect();
    let more = match gaps.len().saturating_sub(REFUSAL_NAMES) {
        0 => String::new(),
        count => format!("; and {count} more"),
    };
    format!(
        "The PDF would not match the deck: {}{more}. Allow these gaps to export anyway; nothing was written.",
        named.join("; ")
    )
}

/// PDFium's reading of the printed bytes: one page per slide, each the
/// slide's size, with selectable text wherever the slide draws text.
/// Refuses otherwise, and when PDFium cannot read them.
pub(crate) fn verify(
    pdf: &[u8],
    width: f64,
    height: f64,
    draws_text: &[bool],
) -> Result<SlidesPdfVerification, String> {
    let refused = |detail: String| format!("The printed PDF {detail}; nothing was written");
    let document = crate::glass_pdf::PdfDocument::open(pdf.to_vec())
        .map_err(|error| refused(format!("could not be read back ({error})")))?;
    let pages = document
        .pages()
        .map_err(|error| refused(format!("could not be read back ({error})")))?;
    if pages.len() != draws_text.len() {
        return Err(refused(format!(
            "has {} pages for {} slides",
            pages.len(),
            draws_text.len()
        )));
    }
    let mut max_page_size_delta_pt: f64 = 0.0;
    let mut pages_with_text = 0;
    for (page, draws_text) in pages.iter().zip(draws_text) {
        let delta = (f64::from(page.width_points) - width)
            .abs()
            .max((f64::from(page.height_points) - height).abs());
        if delta > PAGE_SIZE_TOLERANCE_PT {
            return Err(refused(format!(
                "page {} is {} x {} pt, not the slide's {width} x {height} pt",
                page.page_number, page.width_points, page.height_points
            )));
        }
        max_page_size_delta_pt = max_page_size_delta_pt.max(delta);
        if *draws_text {
            let content = document
                .page_content(page.page_number)
                .map_err(|error| refused(format!("could not be read back ({error})")))?;
            if content
                .text_spans
                .iter()
                .all(|span| span.text.trim().is_empty())
            {
                return Err(refused(format!(
                    "page {} has no selectable text, though its slide draws text",
                    page.page_number
                )));
            }
            pages_with_text += 1;
        }
    }
    Ok(SlidesPdfVerification {
        pages: pages.len(),
        max_page_size_delta_pt,
        page_size_tolerance_pt: PAGE_SIZE_TOLERANCE_PT,
        pages_with_text,
    })
}

#[cfg(test)]
#[path = "glass_slides_pdf_tests.rs"]
mod tests;
