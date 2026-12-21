//! What `create_pdf_from_html` holds a Chromium print to before it keeps
//! it, and what it reports about it. Every fact is read back from the
//! printed bytes through GlassPDF, never assumed from the HTML:
//!
//! - blank pages (a render of one flat colour), which every mode refuses:
//!   a page that shows nothing is overflow or a trailing page break, never
//!   artwork, so no allowance keeps it;
//! - pages without selectable text, which selectable mode refuses unless
//!   the call declares them artwork (`imagePages`);
//! - the fonts the pages draw text with, embedded or not (a face that is
//!   not embedded is a warning: a viewer substitutes its own);
//! - the file's size against the 10 MB deck norm (a report, never a
//!   refusal);
//! - whether every external link in the HTML became a link annotation;
//! - the outline (Chromium builds it from the headings) and whether the
//!   file is tagged;
//! - the effective resolution of each page's images.
//!
//! [`check_print`] takes bytes, so these gates are tested without a
//! browser. Whether two prints of one document are byte-identical is not
//! reported here: `headless::tests::print_to_pdf_repeatability_is_measured`
//! measures it and records the result as evidence.

use std::collections::BTreeSet;
use std::sync::Arc;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::glass_pdf::{PdfDocument, PdfError, PdfErrorKind, PdfHooks, PdfLimits, PdfLinkTarget};

/// The deck norm a printed PDF's size is reported against: 10 MiB.
pub(super) const SIZE_THRESHOLD_BYTES: usize = 10 * 1024 * 1024;

/// The width a textless page is rendered at to see whether it shows
/// anything: GlassPDF's smallest render. Only textless pages are rendered.
const BLANK_CHECK_WIDTH_PX: u32 = PdfLimits::CURRENT.min_render_width_px;

/// At most this many outline entries are read back.
const MAX_OUTLINE_ENTRIES: usize = 512;

/// The schemes an `<a href>` must have to count as an external link.
/// Chromium writes each as a URI link annotation; anything else (a
/// relative path, `javascript:`, `data:`) is not counted.
const EXTERNAL_LINK_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HtmlTextMode {
    #[default]
    Selectable,
    Image,
}

/// Which printed pages may lack selectable text: none in selectable mode
/// except the declared `image_pages`, any in image mode. Neither mode keeps
/// a blank page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HtmlTextPolicy {
    pub(super) mode: HtmlTextMode,
    /// 1-based pages a selectable document declares artwork, sorted and
    /// unique. Empty in image mode, which allows every page.
    pub(super) image_pages: Vec<u32>,
}

impl HtmlTextPolicy {
    /// From a pdf_export call's `textMode` and `imagePages`.
    pub(super) fn from_input(input: &Value) -> Result<Self, String> {
        let mode: HtmlTextMode =
            input
                .get("textMode")
                .map_or(Ok(HtmlTextMode::default()), |value| {
                    serde_json::from_value(value.clone())
                        .map_err(|_| "Invalid 'textMode': use 'selectable' or 'image'".to_string())
                })?;
        let Some(value) = input.get("imagePages") else {
            return Ok(Self {
                mode,
                image_pages: Vec::new(),
            });
        };
        let mut image_pages: Vec<u32> = serde_json::from_value(value.clone())
            .ok()
            .filter(|pages: &Vec<u32>| pages.iter().all(|page| *page >= 1))
            .ok_or_else(|| {
                "Invalid 'imagePages': use an array of 1-based page numbers, such as [1]"
                    .to_string()
            })?;
        if mode == HtmlTextMode::Image && !image_pages.is_empty() {
            return Err(
                "'imagePages' is for textMode:'selectable'; textMode:'image' already \
                        lets every page lack selectable text"
                    .into(),
            );
        }
        image_pages.sort_unstable();
        image_pages.dedup();
        Ok(Self { mode, image_pages })
    }
}

/// The report on a print, or why it must not be kept. `html` is the
/// document as the author wrote it (assets embedded), whose links are
/// counted. A print PDFium cannot be bound to read is kept, reported
/// unverified; one it reads but cannot check (a Stop at any point of the
/// check, damaged output) is refused.
pub(super) fn check_print(
    bytes: &[u8],
    html: &str,
    policy: &HtmlTextPolicy,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<Map<String, Value>, String> {
    let mut report = Map::new();
    let mut warnings = Vec::new();
    let size_gate = size_gate(bytes.len());
    if size_gate["withinThreshold"] == false {
        warnings.push(format!(
            "The PDF is {} bytes, over the {SIZE_THRESHOLD_BYTES}-byte (10 MB) deck norm; \
             downscale or recompress its images before sending it.",
            bytes.len()
        ));
    }
    report.insert("sizeGate".into(), size_gate);

    let checked = PdfDocument::open_with_hooks(bytes.to_vec(), hooks.clone())
        .and_then(|pdf| pdf.text_census().map(|census| (pdf, census)));
    let (pdf, census) = match checked {
        Ok(checked) => checked,
        Err(error) if error.is_backend_unavailable() => {
            report.insert("textVerified".into(), json!(false));
            report.insert(
                "verification".into(),
                json!(format!("selectable-text check could not run: {error}")),
            );
            report.insert("fonts".into(), Value::Null);
            report.insert("fontsVerified".into(), json!(false));
            report.insert(
                "fontsVerification".into(),
                json!(format!("font read-back could not run: {error}")),
            );
            return Ok(report);
        }
        Err(error) => return Err(not_kept(&error)),
    };

    let without_text = census.pages_without_text();
    let past_end: Vec<u32> = policy
        .image_pages
        .iter()
        .copied()
        .filter(|page| *page > census.pages)
        .collect();
    if !past_end.is_empty() {
        return Err(format!(
            "imagePages names page(s) {} but the print has {} page(s), so it was not kept. \
             Check the layout: the pages are not where the call expects them.",
            page_list(&past_end),
            census.pages
        ));
    }
    let blank = blank_pages(&pdf, &without_text, hooks.as_ref()).map_err(|e| not_kept(&e))?;
    let refused: Vec<u32> = without_text
        .iter()
        .copied()
        .filter(|page| {
            policy.mode == HtmlTextMode::Selectable
                && !policy.image_pages.contains(page)
                && !blank.contains(page)
        })
        .collect();
    let mut why = Vec::new();
    if !blank.is_empty() {
        why.push(format!(
            "page(s) {} of {} are blank (they show nothing): almost always overflow, content \
             taller than its @page box or a trailing page break. Fix the HTML; neither \
             imagePages nor textMode:'image' keeps a blank page.",
            page_list(&blank),
            census.pages
        ));
    }
    if let Some(first) = refused.first() {
        why.push(format!(
            "page(s) {} of {} show something but have no selectable text. A page showing only \
             a background or the edge of a box is overflow too: fix the HTML. For an artwork \
             page, list it in imagePages (for example imagePages:[{first}]) and verify it with \
             textSource:'ocr'; for a document that is all artwork, set textMode:'image'. Do \
             not add invisible duplicate text.",
            page_list(&refused),
            census.pages
        ));
    }
    if !why.is_empty() {
        return Err(format!("The printed PDF was not kept: {}", why.join(" ")));
    }
    report.insert("pageCount".into(), json!(census.pages));
    report.insert("textVerified".into(), json!(census.chars > 0));
    report.insert("textChars".into(), json!(census.chars));
    report.insert("selectableTextAvailable".into(), json!(census.chars > 0));
    report.insert("pagesWithoutText".into(), json!(without_text));

    match pdf.fonts(pdf.page_count()) {
        Ok(fonts) => {
            let (embedded, not_embedded): (Vec<_>, Vec<_>) =
                fonts.fonts.into_iter().partition(|font| font.embedded);
            let names = |fonts: Vec<crate::glass_pdf::PdfFontUsage>| {
                fonts.into_iter().map(|font| font.name).collect::<Vec<_>>()
            };
            let not_embedded = names(not_embedded);
            if !not_embedded.is_empty() {
                warnings.push(format!(
                    "Not embedded, so a viewer substitutes its own face: {}.",
                    not_embedded.join(", ")
                ));
            }
            if fonts.truncated {
                report.insert(
                    "fontsVerification".into(),
                    json!(format!(
                        "only the first {} page(s) were read",
                        fonts.pages_checked
                    )),
                );
            }
            report.insert(
                "fontsVerified".into(),
                json!(not_embedded.is_empty() && !fonts.truncated),
            );
            report.insert(
                "fonts".into(),
                json!({"embedded": names(embedded), "notEmbedded": not_embedded}),
            );
        }
        Err(error) if error.kind == PdfErrorKind::Cancelled => return Err(not_kept(&error)),
        Err(error) => {
            report.insert("fonts".into(), Value::Null);
            report.insert("fontsVerified".into(), json!(false));
            report.insert(
                "fontsVerification".into(),
                json!(format!("font read-back could not run: {error}")),
            );
        }
    }

    let links = measured(link_survival(&pdf, html, hooks.as_ref()))?;
    if let Some(missing) = links
        .get("missingExternal")
        .and_then(Value::as_array)
        .filter(|m| !m.is_empty())
    {
        warnings.push(format!(
            "{} external link(s) in the HTML are not links in the PDF (hidden, or not \
                 printed): {}.",
            missing.len(),
            missing
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    report.insert("links".into(), links);
    let outline = pdf.outline(MAX_OUTLINE_ENTRIES);
    report.insert(
        "outline".into(),
        json!({"entries": outline.items.len(), "truncated": outline.truncated}),
    );
    report.insert(
        "tagged".into(),
        measured(pdf.structure(1, 1).map(|structure| json!(structure.tagged)))?,
    );
    report.insert(
        "imageDpi".into(),
        measured(image_dpi(&pdf, hooks.as_ref()))?,
    );
    if !warnings.is_empty() {
        report.insert("warnings".into(), json!(warnings));
    }
    Ok(report)
}

/// `bytes` against [`SIZE_THRESHOLD_BYTES`].
fn size_gate(bytes: usize) -> Value {
    json!({
        "bytes": bytes,
        "thresholdBytes": SIZE_THRESHOLD_BYTES,
        "withinThreshold": bytes <= SIZE_THRESHOLD_BYTES,
    })
}

/// A read's value, or `{"unmeasured": why}`; a Stop refuses the print.
fn measured(result: Result<Value, PdfError>) -> Result<Value, String> {
    match result {
        Err(error) if error.kind == PdfErrorKind::Cancelled => Err(not_kept(&error)),
        result => Ok(result.unwrap_or_else(|error| json!({"unmeasured": error.to_string()}))),
    }
}

fn not_kept(error: &PdfError) -> String {
    format!("The printed PDF could not be checked, so it was not kept: {error}")
}

/// The gate's own page walks ask the host before each page, as the core's
/// walks do, so a Stop does not wait for a long print's read-backs.
fn check_cancelled(hooks: &dyn PdfHooks) -> Result<(), PdfError> {
    if hooks.is_cancelled() {
        return Err(PdfError::new(
            PdfErrorKind::Cancelled,
            "the check was cancelled by the host before it finished",
        ));
    }
    Ok(())
}

/// The pages among `pages` that show nothing: rendered at
/// [`BLANK_CHECK_WIDTH_PX`], every pixel is one colour. Nothing drawn,
/// white on white, a page-filling background alone and a flat full-bleed
/// image all qualify. A page that draws a background inside margins or the
/// edge of a box shows two colours, so it is not blank here: the gate
/// cannot tell that overflow from vector artwork (Chromium prints SVG and
/// CSS gradients as paths, not images).
fn blank_pages(
    pdf: &PdfDocument,
    pages: &[u32],
    hooks: &dyn PdfHooks,
) -> Result<Vec<u32>, PdfError> {
    let mut blank = Vec::new();
    for &page in pages {
        check_cancelled(hooks)?;
        let png = pdf.render_page(page as usize, BLANK_CHECK_WIDTH_PX)?;
        let raster = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|error| {
                PdfError::new(
                    PdfErrorKind::Backend,
                    format!("Could not decode page {page}'s render: {error}"),
                )
            })?
            .to_rgba8();
        let mut pixels = raster.pixels();
        let first = pixels.next();
        if pixels.all(|pixel| Some(pixel) == first) {
            blank.push(page);
        }
    }
    Ok(blank)
}

fn page_list(pages: &[u32]) -> String {
    pages
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `<a href>` targets in `html`, counted from its source: the distinct
/// external URLs (normalized as `url` parses them) and the number of
/// in-document (`#id`) anchors.
fn html_links(html: &str) -> (BTreeSet<String>, usize) {
    let anchors =
        Regex::new(r#"(?is)<a\s(?:[^>]*?\s)?href\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#)
            .expect("the anchor pattern compiles");
    let mut external = BTreeSet::new();
    let mut internal = 0;
    for capture in anchors.captures_iter(html) {
        let raw = capture
            .get(1)
            .or_else(|| capture.get(2))
            .or_else(|| capture.get(3))
            .map_or("", |href| href.as_str());
        let href = decode_entities(raw.trim());
        if href.len() > 1 && href.starts_with('#') {
            internal += 1;
        } else if let Some(url) = external_url(&href) {
            external.insert(url);
        }
    }
    (external, internal)
}

/// The five entities an attribute value commonly carries.
fn decode_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn external_url(href: &str) -> Option<String> {
    url::Url::parse(href)
        .ok()
        .filter(|url| EXTERNAL_LINK_SCHEMES.contains(&url.scheme()))
        .map(String::from)
}

/// The HTML's external links against the PDF's URI link annotations, and
/// its `#id` anchors against the PDF's page links. A link that wraps onto
/// two lines is two annotations, so only the external URLs are compared.
fn link_survival(pdf: &PdfDocument, html: &str, hooks: &dyn PdfHooks) -> Result<Value, PdfError> {
    let (in_html, internal_in_html) = html_links(html);
    let mut in_pdf = BTreeSet::new();
    let mut internal_in_pdf = 0;
    for page_number in 1..=pdf.page_count() {
        check_cancelled(hooks)?;
        for link in pdf.page_content(page_number)?.links {
            match link.target {
                PdfLinkTarget::ExternalUrl { uri } => {
                    in_pdf.insert(external_url(&uri).unwrap_or(uri));
                }
                PdfLinkTarget::InternalPage { .. } => internal_in_pdf += 1,
            }
        }
    }
    let missing: Vec<&String> = in_html.difference(&in_pdf).collect();
    Ok(json!({
        "externalInHtml": in_html.len(),
        "externalInPdf": in_pdf.len(),
        "missingExternal": missing,
        "internalInHtml": internal_in_html,
        "internalInPdf": internal_in_pdf,
    }))
}

/// Each page that draws images: how many, and the lowest effective
/// resolution among them, in pixels per inch of the drawn box (the lower
/// of its two axes). An image drawn with no area has no resolution.
fn image_dpi(pdf: &PdfDocument, hooks: &dyn PdfHooks) -> Result<Value, PdfError> {
    let mut pages = Vec::new();
    for page_number in 1..=pdf.page_count() {
        check_cancelled(hooks)?;
        let images = pdf.images(page_number)?;
        if images.is_empty() {
            continue;
        }
        let min_dpi = images
            .iter()
            .filter_map(|image| {
                let [left, bottom, right, top] = image.bbox;
                let (width, height) = (right - left, top - bottom);
                (width > 0.0 && height > 0.0).then(|| {
                    (image.width_px as f32 * 72.0 / width)
                        .min(image.height_px as f32 * 72.0 / height)
                })
            })
            .reduce(f32::min)
            .map(f32::round);
        pages.push(json!({"page": page_number, "images": images.len(), "minDpi": min_dpi}));
    }
    Ok(json!(pages))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_pdf::{assemble_pdf, hooks_for, pdfium_or_skip, stream};

    /// What one hand-built page draws.
    #[derive(Clone, Copy)]
    enum Page {
        /// `text` in base-14 Helvetica, not embedded.
        Text(&'static str),
        /// Nothing: an overflow page.
        Blank,
        /// The shared image, drawn over most of the page (a cover photo).
        Image,
        /// Two filled paths and no image (an SVG or gradient cover, which
        /// Chromium prints as paths).
        Vector,
    }

    /// Letter pages drawing `pages`. Page 1 also carries a URI link to
    /// https://example.com/kept and draws a 100 x 50 pixel image twice: into
    /// a 72 x 72 point box (100 by 50 dpi) and a 144 x 144 box (50 by 25
    /// dpi). The catalog has a one-entry outline and is marked tagged.
    fn printed(pages: &[Page]) -> Vec<u8> {
        let first_page = 7;
        let kids = (0..pages.len())
            .map(|index| format!("{} 0 R", first_page + index * 2))
            .collect::<Vec<_>>()
            .join(" ");
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R /MarkInfo << /Marked true >> >>"
                .to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_string(),
            "<< /Type /Outlines /First 5 0 R /Last 5 0 R /Count 1 >>".to_string(),
            format!("<< /Title (Heading) /Parent 4 0 R /Dest [{first_page} 0 R /Fit] >>"),
            format!(
                "<< /Type /XObject /Subtype /Image /Width 100 /Height 50 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8 /Length 5000 >>\nstream\n{}\nendstream",
                "\u{7f}".repeat(5000)
            ),
        ];
        for (index, page) in pages.iter().enumerate() {
            let mut content = match page {
                Page::Text(text) => format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET"),
                Page::Blank => String::new(),
                Page::Image => "q 468 0 0 648 72 72 cm /Im1 Do Q".to_string(),
                Page::Vector => {
                    "0.1 0.2 0.5 rg 72 72 468 648 re f 1 0.8 0 rg 206 296 200 200 re f".to_string()
                }
            };
            let mut extras = String::new();
            if index == 0 {
                content.push_str(
                    " q 72 0 0 72 300 500 cm /Im1 Do Q q 144 0 0 144 300 300 cm /Im1 Do Q",
                );
                extras.push_str(
                    " /Annots [<< /Type /Annot /Subtype /Link /Rect [72 650 200 670] /Border [0 0 0] \
                     /A << /S /URI /URI (https://example.com/kept) >> >>]",
                );
            }
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> \
                 /XObject << /Im1 6 0 R >> >> /Contents {} 0 R{extras} >>",
                first_page + index * 2 + 1
            ));
            objects.push(stream(&content));
        }
        assemble_pdf(&objects)
    }

    fn policy(mode: HtmlTextMode, image_pages: &[u32]) -> HtmlTextPolicy {
        HtmlTextPolicy {
            mode,
            image_pages: image_pages.to_vec(),
        }
    }

    /// The gate on `bytes`, or `None` (a skip naming PDFium) when the
    /// library is not bound, which is the one case it keeps unchecked.
    fn gate(
        bytes: &[u8],
        html: &str,
        policy: &HtmlTextPolicy,
    ) -> Option<Result<Map<String, Value>, String>> {
        let result = check_print(bytes, html, policy, &hooks_for(None));
        if let Ok(report) = &result {
            if report.get("pageCount").is_none() {
                eprintln!("Skipping the HTML export gate: {}", report["verification"]);
                return None;
            }
        }
        Some(result)
    }

    #[test]
    fn selectable_mode_refuses_an_undeclared_artwork_page_and_names_it() {
        let bytes = printed(&[Page::Text("Page one text"), Page::Vector]);
        let Some(result) = gate(&bytes, "", &policy(HtmlTextMode::Selectable, &[])) else {
            return;
        };
        let error = result.unwrap_err();
        assert!(
            error.contains("page(s) 2 of 2 show something but have no selectable text"),
            "{error}"
        );
        assert!(error.contains("imagePages:[2]"), "{error}");
        assert!(!error.contains("blank"), "{error}");
    }

    /// The allowance cannot keep an overflow page: a blank page is refused
    /// in every mode, even when declared, and the refusal never offers
    /// imagePages for it.
    #[test]
    fn a_blank_page_is_refused_in_every_mode_even_when_declared() {
        let bytes = printed(&[Page::Text("Page one text"), Page::Blank, Page::Vector]);
        let Some(result) = gate(&bytes, "", &policy(HtmlTextMode::Selectable, &[])) else {
            return;
        };
        let error = result.unwrap_err();
        assert!(error.contains("page(s) 2 of 3 are blank"), "{error}");
        assert!(error.contains("page(s) 3 of 3 show something"), "{error}");
        assert!(error.contains("imagePages:[3]"), "{error}");
        assert!(!error.contains("imagePages:[2]"), "{error}");
        for declared in [
            policy(HtmlTextMode::Selectable, &[2, 3]),
            policy(HtmlTextMode::Image, &[]),
        ] {
            let error = gate(&bytes, "", &declared).unwrap().unwrap_err();
            assert!(
                error.contains("page(s) 2 of 3 are blank") && !error.contains("show something"),
                "{declared:?}: {error}"
            );
        }
    }

    #[test]
    fn image_mode_and_declared_image_pages_keep_artwork_pages_and_report_them() {
        let bytes = printed(&[Page::Text("Page one text"), Page::Image, Page::Vector]);
        for allowed in [
            policy(HtmlTextMode::Image, &[]),
            policy(HtmlTextMode::Selectable, &[2, 3]),
        ] {
            let Some(result) = gate(&bytes, "", &allowed) else {
                return;
            };
            let report = result.unwrap_or_else(|error| panic!("{allowed:?}: {error}"));
            assert_eq!(report["pagesWithoutText"], json!([2, 3]), "{allowed:?}");
            assert_eq!(report["pageCount"], json!(3));
        }
        // An allowance for page 2 does not cover page 3.
        let Some(result) = gate(&bytes, "", &policy(HtmlTextMode::Selectable, &[2])) else {
            return;
        };
        let error = result.unwrap_err();
        assert!(error.contains("page(s) 3 of 3 show something"), "{error}");
    }

    #[test]
    fn image_pages_past_the_last_page_are_refused() {
        let bytes = printed(&[Page::Text("Only page")]);
        let Some(result) = gate(&bytes, "", &policy(HtmlTextMode::Selectable, &[1, 3])) else {
            return;
        };
        let error = result.unwrap_err();
        assert!(
            error.contains("imagePages names page(s) 3 but the print has 1 page(s)"),
            "{error}"
        );
    }

    #[test]
    fn a_non_embedded_base14_font_is_reported_and_warned_not_refused() {
        let bytes = printed(&[Page::Text("Helvetica is not embedded")]);
        let Some(result) = gate(&bytes, "", &policy(HtmlTextMode::Selectable, &[])) else {
            return;
        };
        let report = result.unwrap();
        assert_eq!(
            report["fonts"],
            json!({"embedded": [], "notEmbedded": ["Helvetica"]})
        );
        assert_eq!(report["fontsVerified"], false);
        assert!(
            report["warnings"][0]
                .as_str()
                .is_some_and(|warning| warning.contains("Helvetica")),
            "{report:?}"
        );
    }

    #[test]
    fn size_links_outline_tags_and_image_resolution_are_read_back() {
        let bytes = printed(&[Page::Text("Linked page")]);
        let html = r##"<p><a href="https://example.com/kept">kept</a>
            <a class=x href='https://example.com/dropped?a=1&amp;b=2'>dropped</a>
            <a href=mailto:someone@example.com>mail</a> <a href="#top">top</a>
            <a data-href="https://example.com/not-a-link">data</a> <a href="page.html">relative</a></p>"##;
        let Some(result) = gate(
            bytes.as_slice(),
            html,
            &policy(HtmlTextMode::Selectable, &[]),
        ) else {
            return;
        };
        let report = result.unwrap();
        assert_eq!(
            report["sizeGate"],
            json!({"bytes": bytes.len(), "thresholdBytes": 10_485_760, "withinThreshold": true})
        );
        assert_eq!(
            report["links"],
            json!({
                "externalInHtml": 3,
                "externalInPdf": 1,
                "missingExternal": ["https://example.com/dropped?a=1&b=2", "mailto:someone@example.com"],
                "internalInHtml": 1,
                "internalInPdf": 0,
            })
        );
        assert!(report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning.as_str().unwrap().starts_with("2 external link(s)")));
        assert_eq!(report["outline"], json!({"entries": 1, "truncated": false}));
        assert_eq!(report["tagged"], true);
        // The lower of page 1's two draws: 100 x 50 pixels in 144 points.
        assert_eq!(
            report["imageDpi"],
            json!([{"page": 1, "images": 2, "minDpi": 25.0}])
        );
    }

    /// Always stopped.
    struct Stopped;
    impl PdfHooks for Stopped {
        fn is_cancelled(&self) -> bool {
            true
        }
    }

    /// Each page walk the gate adds to the core's asks the host first, and
    /// a Stop in any of them refuses the print rather than keeping it
    /// half-reported.
    #[test]
    fn the_gates_own_page_walks_stop_on_a_stop() {
        let bytes = printed(&[Page::Text("Page one text"), Page::Blank]);
        let Some(pdf) = pdfium_or_skip(PdfDocument::open(bytes), "the gate's page walks") else {
            return;
        };
        for (what, result) in [
            ("links", link_survival(&pdf, "", &Stopped).map(drop)),
            ("imageDpi", image_dpi(&pdf, &Stopped).map(drop)),
            ("blank", blank_pages(&pdf, &[2], &Stopped).map(drop)),
        ] {
            assert_eq!(result.unwrap_err().kind, PdfErrorKind::Cancelled, "{what}");
        }
        let stop = PdfError::new(PdfErrorKind::Cancelled, "stop");
        assert!(measured(Err(stop)).unwrap_err().contains("not kept"));
        let other = PdfError::new(PdfErrorKind::Backend, "unreadable");
        assert_eq!(
            measured(Err(other)).unwrap(),
            json!({"unmeasured": "unreadable"})
        );
    }

    #[test]
    fn a_print_pdfium_reads_but_cannot_check_is_refused() {
        let Some(result) = gate(b"%PDF-1.4 not really", "", &HtmlTextPolicy::default()) else {
            return;
        };
        assert!(result
            .unwrap_err()
            .contains("could not be checked, so it was not kept"));
    }

    #[test]
    fn the_size_gate_is_a_report_at_the_deck_norm() {
        assert_eq!(size_gate(SIZE_THRESHOLD_BYTES)["withinThreshold"], true);
        assert_eq!(
            size_gate(SIZE_THRESHOLD_BYTES + 1)["withinThreshold"],
            false
        );
        assert_eq!(SIZE_THRESHOLD_BYTES, 10_485_760);
    }

    #[test]
    fn the_text_policy_reads_image_pages_and_refuses_bad_ones() {
        assert_eq!(
            HtmlTextPolicy::from_input(&json!({"imagePages": [3, 1, 3]})).unwrap(),
            policy(HtmlTextMode::Selectable, &[1, 3])
        );
        assert_eq!(
            HtmlTextPolicy::from_input(&json!({})).unwrap(),
            HtmlTextPolicy::default()
        );
        for bad in [
            json!({"imagePages": [0]}),
            json!({"imagePages": "1"}),
            json!({"imagePages": [-1]}),
            json!({"textMode": "image", "imagePages": [1]}),
            json!({"textMode": "anything"}),
        ] {
            assert!(HtmlTextPolicy::from_input(&bad).is_err(), "{bad}");
        }
    }
}
