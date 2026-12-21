//! Bounded native drawings for the single new-document writer. Hosts resolve
//! asset references; the core accepts and retains only owned image bytes.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use serde::{Deserialize, Serialize};

use super::create::DocxCreateSpec;
use super::wml::{escape_text, forbidden_xml_char};

pub const MAX_CREATE_IMAGES: usize = 16;
pub const MAX_CREATE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CREATE_IMAGE_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_CREATE_IMAGE_WIDTH_TWIPS: u32 = 9360;
/// Absolute body bound; a header and inline spacing can reduce available height.
pub const MAX_CREATE_IMAGE_HEIGHT_TWIPS: u32 = 12960;
pub const MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS: u32 = 1440;
pub const MAX_CREATE_HEADER_TEXT_CHARS: usize = 128;
/// Accessible descriptions are bounded in UTF-8 bytes.
pub const MAX_IMAGE_ALT_TEXT_BYTES: usize = 2048;
/// DrawingML extents are EMU; edits and limits are twips.
pub const EMU_PER_TWIP: u64 = 635;
const MIB: usize = 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 25_000_000;
const MAX_IMAGE_DIMENSION: u32 = 10_000;
const MAX_DECODE_BYTES: u64 = 100 * 1024 * 1024;
const PAGE_HEIGHT_TWIPS: u32 = 15840;
const BOTTOM_MARGIN_TWIPS: u32 = 1440;
const HEADER_DISTANCE_TWIPS: u32 = 720;
const HEADER_TEXT_HEIGHT_TWIPS: u32 = 960;
const IMAGE_LINE_ALLOWANCE_TWIPS: u32 = 240;

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxImageFormat {
    Png,
    Jpeg,
}

impl DocxImageFormat {
    pub(super) fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }

    pub(super) fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    fn decoder_format(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
        }
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxImageSpec {
    /// Native PNG/JPEG bytes. The core never reads a path or fetches a URL.
    pub bytes: Vec<u8>,
    pub format: DocxImageFormat,
    /// Explicit display dimensions in twentieths of a point (1440 = 1 inch).
    /// Width cannot exceed the new document's text column
    /// (`MAX_CREATE_IMAGE_WIDTH_TWIPS`).
    pub width_twips: u32,
    pub height_twips: u32,
    /// Required accessible description (see `MAX_IMAGE_ALT_TEXT_BYTES`).
    pub alt_text: String,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxBodyImage {
    /// Zero-based index in `DocxCreateSpec.paragraphs`, excluding its title.
    /// Images sharing an index appear in their input order.
    pub after_paragraph: usize,
    pub image: DocxImageSpec,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxFirstPageHeader {
    /// Optional short plain text below the image: at most
    /// `MAX_CREATE_HEADER_TEXT_CHARS` Unicode scalars, without tabs or line
    /// breaks. Rendered at 10 points.
    #[serde(default)]
    pub text: Option<String>,
    /// A native image at most `MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS` tall.
    /// Subsequent pages have no header.
    #[serde(default)]
    pub image: Option<DocxImageSpec>,
}

impl DocxImageSpec {
    /// An image at its natural size — 96 pixels to the inch — scaled down,
    /// never up, to fit the text column and one page. The format is read
    /// from the bytes. A host that was handed a file builds its spec here
    /// so every host sizes an image the same way.
    pub fn fitted(bytes: Vec<u8>, alt_text: String) -> Result<Self, String> {
        let (format, width, height) = format_and_pixels(&bytes)?;
        const TWIPS_PER_PIXEL: f64 = 15.0;
        let natural = (
            f64::from(width) * TWIPS_PER_PIXEL,
            f64::from(height) * TWIPS_PER_PIXEL,
        );
        let scale = (f64::from(MAX_CREATE_IMAGE_WIDTH_TWIPS) / natural.0)
            .min(f64::from(MAX_CREATE_IMAGE_HEIGHT_TWIPS) / natural.1)
            .min(1.0);
        Ok(Self {
            bytes,
            format,
            width_twips: ((natural.0 * scale).round() as u32).max(1),
            height_twips: ((natural.1 * scale).round() as u32).max(1),
            alt_text,
        })
    }

    /// A picture taking the place of another, as Word's Change Picture
    /// sizes it: `width_twips` wide (at most the text column), as tall as
    /// the new image's own shape makes it. One taller than a page is scaled
    /// down, shape kept, to `MAX_CREATE_IMAGE_HEIGHT_TWIPS`. A host that
    /// replaces a picture passes the width `image_placements` reports.
    pub fn fitted_within(
        bytes: Vec<u8>,
        alt_text: String,
        width_twips: u32,
    ) -> Result<Self, String> {
        if width_twips == 0 {
            return Err("the picture being replaced has no width".into());
        }
        let (format, width, height) = format_and_pixels(&bytes)?;
        let frame = f64::from(width_twips.min(MAX_CREATE_IMAGE_WIDTH_TWIPS));
        let tall = frame * f64::from(height) / f64::from(width);
        let scale = (f64::from(MAX_CREATE_IMAGE_HEIGHT_TWIPS) / tall).min(1.0);
        Ok(Self {
            bytes,
            format,
            width_twips: ((frame * scale).round() as u32).max(1),
            height_twips: ((tall * scale).round() as u32).max(1),
            alt_text,
        })
    }

    /// A logo for `set_header_footer_image`: scaled down, shape kept, to
    /// at most `MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS` tall; one that fits
    /// is unchanged. A host handed a file sizes a logo as
    /// `fitted(bytes, alt_text)?.within_header()`.
    pub fn within_header(self) -> Self {
        if self.height_twips <= MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS {
            return self;
        }
        let scale = f64::from(MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS) / f64::from(self.height_twips);
        Self {
            width_twips: ((f64::from(self.width_twips) * scale).round() as u32).max(1),
            height_twips: MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS,
            ..self
        }
    }
}

/// The format a picture's bytes declare, and its size in pixels.
fn format_and_pixels(bytes: &[u8]) -> Result<(DocxImageFormat, u32, u32), String> {
    let format = match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => DocxImageFormat::Png,
        Ok(image::ImageFormat::Jpeg) => DocxImageFormat::Jpeg,
        _ => return Err("only PNG and JPEG images can be inserted".into()),
    };
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), format.decoder_format())
        .into_dimensions()
        .map_err(|error| format!("the image could not be read: {error}"))?;
    if width == 0 || height == 0 {
        return Err("the image has no pixels".into());
    }
    Ok((format, width, height))
}

/// Validate all allocation and placement bounds before the writer allocates
/// any package parts. Return the top margin reserved for the first header.
pub(super) fn validate(spec: &DocxCreateSpec) -> Result<u32, String> {
    let header_image = spec
        .first_page_header
        .as_ref()
        .and_then(|h| h.image.as_ref());
    if spec.body_images.len() + usize::from(header_image.is_some()) > MAX_CREATE_IMAGES {
        return Err(format!(
            "new documents support at most {MAX_CREATE_IMAGES} images"
        ));
    }
    let mut total = 0usize;
    for image in spec
        .body_images
        .iter()
        .map(|b| &b.image)
        .chain(header_image)
    {
        if image.bytes.is_empty() || image.bytes.len() > MAX_CREATE_IMAGE_BYTES {
            return Err(format!(
                "image bytes must be nonempty and no larger than {} MiB",
                MAX_CREATE_IMAGE_BYTES / MIB
            ));
        }
        total += image.bytes.len(); // At most MAX_CREATE_IMAGES bounded inputs: no overflow.
    }
    if total > MAX_CREATE_IMAGE_TOTAL_BYTES {
        return Err(format!(
            "combined image bytes exceed the {} MiB creation limit",
            MAX_CREATE_IMAGE_TOTAL_BYTES / MIB
        ));
    }
    let top_margin = if let Some(header) = &spec.first_page_header {
        let text = header.text.as_deref().unwrap_or("");
        if header.image.is_none() && text.trim().is_empty() {
            return Err("first-page header requires an image or nonempty text".into());
        }
        if text.chars().count() > MAX_CREATE_HEADER_TEXT_CHARS
            || text.contains(['\n', '\r', '\t'])
            || forbidden_xml_char(text).is_some()
        {
            return Err(format!("first-page header text must be at most {MAX_CREATE_HEADER_TEXT_CHARS} Unicode scalars without line breaks, tabs, or invalid XML characters"));
        }
        if let Some(image) = &header.image {
            validate_image(image, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS)?;
        }
        let image_height = header.image.as_ref().map_or(0, |i| i.height_twips);
        let text_height = if text.trim().is_empty() {
            0
        } else {
            HEADER_TEXT_HEIGHT_TWIPS
        };
        1440.max(HEADER_DISTANCE_TWIPS + image_height + text_height + IMAGE_LINE_ALLOWANCE_TWIPS)
    } else {
        1440
    };
    let body_height =
        (PAGE_HEIGHT_TWIPS - top_margin - BOTTOM_MARGIN_TWIPS - IMAGE_LINE_ALLOWANCE_TWIPS)
            .min(MAX_CREATE_IMAGE_HEIGHT_TWIPS);
    for body_image in &spec.body_images {
        if body_image.after_paragraph >= spec.paragraphs.len() {
            return Err(format!(
                "body image after_paragraph {} is outside the supplied paragraph list",
                body_image.after_paragraph
            ));
        }
        validate_image(&body_image.image, body_height)?;
    }
    Ok(top_margin)
}

/// The display-size rule, needing no image bytes: a host can refuse a
/// request with it before reading any file.
pub fn validate_display_size(
    width_twips: u32,
    height_twips: u32,
    max_height_twips: u32,
) -> Result<(), String> {
    if width_twips == 0
        || width_twips > MAX_CREATE_IMAGE_WIDTH_TWIPS
        || height_twips == 0
        || height_twips > max_height_twips
    {
        return Err(format!("image display dimensions must have width 1..={MAX_CREATE_IMAGE_WIDTH_TWIPS} and height 1..={max_height_twips} twips to fit the document"));
    }
    Ok(())
}

/// The accessible-description rule, needing no image bytes.
pub fn validate_alt_text(alt_text: &str) -> Result<(), String> {
    if alt_text.trim().is_empty()
        || alt_text.len() > MAX_IMAGE_ALT_TEXT_BYTES
        || forbidden_xml_char(alt_text).is_some()
    {
        return Err(format!(
            "image alt_text must be nonempty valid XML text of at most {MAX_IMAGE_ALT_TEXT_BYTES} UTF-8 bytes"
        ));
    }
    Ok(())
}

pub(super) fn validate_image(image: &DocxImageSpec, max_height: u32) -> Result<(), String> {
    validate_display_size(image.width_twips, image.height_twips, max_height)?;
    validate_alt_text(&image.alt_text)?;
    let format = image.format.decoder_format();
    if image::guess_format(&image.bytes).ok() != Some(format) {
        return Err("image bytes do not match the declared PNG/JPEG format".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(&image.bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("invalid or oversized image: {e}"))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(format!(
            "image dimensions exceed the {}-megapixel creation limit",
            MAX_IMAGE_PIXELS / 1_000_000
        ));
    }
    // Reserve the output allocation as ImageReader::decode does, while
    // checking our pixel limit before any raster allocation occurs.
    limits
        .reserve(decoder.total_bytes())
        .map_err(|e| format!("image decode limit: {e}"))?;
    decoder
        .set_limits(limits)
        .map_err(|e| format!("image decode limit: {e}"))?;
    DynamicImage::from_decoder(decoder).map_err(|e| format!("image could not be decoded: {e}"))?;
    Ok(())
}

/// A picture paragraph's spacing. It overrides the normal paragraph's 108%
/// line height: an inline image must not inherit a proportional height
/// increase that exceeds the page box.
pub(super) const IMAGE_PARAGRAPH_SPACING: &str =
    r#"<w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/>"#;

pub(super) fn paragraph(image: &DocxImageSpec, id: usize, relation: &str) -> String {
    format!(
        "<w:p><w:pPr>{IMAGE_PARAGRAPH_SPACING}</w:pPr><w:r>{}</w:r></w:p>",
        drawing(image, id, relation)
    )
}

/// One inline picture, the `w:drawing` element alone: a new paragraph
/// wraps it, and `replace_image` swaps it into an existing one.
pub(super) fn drawing(image: &DocxImageSpec, id: usize, relation: &str) -> String {
    let cx = u64::from(image.width_twips) * EMU_PER_TWIP;
    let cy = u64::from(image.height_twips) * EMU_PER_TWIP;
    let alt = escape_text(&image.alt_text);
    format!(
        r#"<w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:docPr id="{id}" name="Image {id}" descr="{alt}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="Image {id}" descr="{alt}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{relation}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing>"#
    )
}

pub(super) fn header_text(text: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:r><w:rPr><w:sz w:val="20"/><w:szCs w:val="20"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
        escape_text(text)
    )
}

#[cfg(test)]
#[path = "create_images_tests.rs"]
mod tests;
