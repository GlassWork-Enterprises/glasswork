//! Source images: where each image a page draws sits, its size and filters
//! as stored, and its pixels as a PNG, so a publisher's logo can be taken
//! from one document and reused in another.
//!
//! A page's images are listed in drawing order, descending into form
//! XObjects, so an image a producer wrapped in a form is listed too; its
//! `bbox` is carried through every enclosing form's placement into page
//! space. `extract_image` takes the same page and position.
//!
//! What extraction returns, measured 2026-09-30 against the local PDFium:
//! PDFium's raw read of an image object is its stored pixels without its
//! soft mask, so a transparent logo's hidden pixels show; its rendered read
//! applies the mask but also the object's own rotation or skew, which
//! distorts a turned image into its stored size. So an image drawn
//! axis-aligned (flips included) extracts through the rendered read at its
//! stored size, mask applied, and any other extracts as stored, without
//! its mask; `extract_keeps_mask` says which. The rendered read moves the
//! object's matrix while it runs and regenerates the page's content stream
//! each time it does (pdfium-render's `reset_matrix_impl`), so extraction
//! reads a fresh parse of the bytes, never the handle a caller holds.
//! Nothing here needs the `/P` `extract` permission: like every read, it
//! is reported, not enforced.

use pdfium_render::prelude::PdfDocument as PdfiumDocument;
use pdfium_render::prelude::*;
use serde::Serialize;

use super::{backend, pdfium, PdfDocument, PdfError, PdfErrorKind, PdfLimits};

/// One image a page draws.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfImageInfo {
    pub page: u32,
    /// Position in [`PdfDocument::images`]' list for this page (drawing
    /// order, form XObjects descended): what `extract_image` takes.
    pub index: u32,
    /// `[left, bottom, right, top]` of the image as drawn, in page user
    /// space (where `page_content` reports text), through every enclosing
    /// form's placement.
    pub bbox: [f32; 4],
    /// The stored image's size in pixels.
    pub width_px: u32,
    pub height_px: u32,
    /// The stream's filters as stored, such as `FlateDecode` or `DCTDecode`.
    pub filters: Vec<String>,
    /// Whether `extract_image` applies the image's soft mask or stencil:
    /// true for an image drawn axis-aligned; false for a rotated or skewed
    /// one, which extracts as its stored pixels without any mask.
    pub extract_keeps_mask: bool,
}

/// Where one image object sits on its page, and whether it is drawn
/// axis-aligned (its own matrix neither rotates nor skews it).
struct Placement {
    bbox: [f32; 4],
    axis_aligned: bool,
}

/// Call `visit` with each image page `page` draws, depth first through form
/// XObjects, in drawing order, until it returns `false`. Caller holds the
/// PDFium guard.
fn each_image(
    page: &PdfPage<'_>,
    visit: &mut dyn FnMut(&PdfPageImageObject<'_>, Placement) -> Result<bool, PdfError>,
) -> Result<(), PdfError> {
    let objects = page.objects();
    for index in 0..objects.len() {
        let object = objects.get(index).map_err(object_error)?;
        if !walk(&object, &mut Vec::new(), visit)? {
            break;
        }
    }
    Ok(())
}

/// `object` if it is an image, or the images inside it if it is a form;
/// `false` once `visit` asks to stop. `forms` holds the placement matrix of
/// each enclosing form, outermost first; a child's own bounds are in its
/// form's space (that form's `/Matrix` included), so each placement maps
/// them one level out.
fn walk(
    object: &PdfPageObject<'_>,
    forms: &mut Vec<PdfMatrix>,
    visit: &mut dyn FnMut(&PdfPageImageObject<'_>, Placement) -> Result<bool, PdfError>,
) -> Result<bool, PdfError> {
    if let Some(image) = object.as_image_object() {
        let rect = object.bounds().map_err(object_error)?.to_rect();
        let mut corners = [
            (rect.left(), rect.bottom()),
            (rect.right(), rect.bottom()),
            (rect.right(), rect.top()),
            (rect.left(), rect.top()),
        ];
        for placement in forms.iter().rev() {
            for corner in &mut corners {
                *corner = placement.apply_to_points(corner.0, corner.1);
            }
        }
        let xs = corners.map(|(x, _)| x.value);
        let ys = corners.map(|(_, y)| y.value);
        let matrix = object.matrix().map_err(object_error)?;
        return visit(
            image,
            Placement {
                bbox: [
                    xs.iter().copied().fold(f32::INFINITY, f32::min),
                    ys.iter().copied().fold(f32::INFINITY, f32::min),
                    xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                    ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                ],
                axis_aligned: matrix.b() == 0.0 && matrix.c() == 0.0,
            },
        );
    }
    let Some(form) = object.as_x_object_form_object() else {
        return Ok(true);
    };
    forms.push(object.matrix().map_err(object_error)?);
    for index in 0..form.len() {
        let child = form.get(index).map_err(object_error)?;
        if !walk(&child, forms, visit)? {
            forms.pop();
            return Ok(false);
        }
    }
    forms.pop();
    Ok(true)
}

fn object_error(error: PdfiumError) -> PdfError {
    PdfError::backend(format!("Could not read a page object: {error}"))
}

/// The stored size of one image object.
fn stored_size(image: &PdfPageImageObject<'_>) -> Result<(u32, u32), PdfError> {
    let read = |error: PdfiumError| {
        PdfError::backend(format!("Could not read an image's stored size: {error}"))
    };
    Ok((
        image.width().map_err(read)? as u32,
        image.height().map_err(read)? as u32,
    ))
}

impl PdfDocument {
    /// Every image page `page_number` draws, in drawing order, form
    /// XObjects descended. An image-free page gives an empty list.
    pub fn images(&self, page_number: usize) -> Result<Vec<PdfImageInfo>, PdfError> {
        let _guard = backend::operation_guard();
        let page = pdfium::page_at(self.inner(), page_number)?;
        let mut images = Vec::new();
        each_image(&page, &mut |image, placement| {
            let (width_px, height_px) = stored_size(image)?;
            images.push(PdfImageInfo {
                page: page_number as u32,
                index: images.len() as u32,
                bbox: placement.bbox,
                width_px,
                height_px,
                filters: image
                    .filters()
                    .iter()
                    .map(|filter| filter.name().to_string())
                    .collect(),
                extract_keeps_mask: placement.axis_aligned,
            });
            Ok(true)
        })?;
        Ok(images)
    }

    /// Image `index` of [`images`](Self::images)`(page_number)` as PNG
    /// bytes at its stored size: RGBA when a mask leaves any pixel
    /// transparent, RGB otherwise. An image over `limits.max_image_pixels`
    /// is refused before it is decoded.
    pub fn extract_image(&self, page_number: usize, index: usize) -> Result<Vec<u8>, PdfError> {
        let pixels = {
            let _guard = backend::operation_guard();
            // A fresh parse: the rendered read moves the object's matrix.
            let fresh = backend::open_bytes(
                self.bytes()?.into_owned(),
                self.password().map(|password| password.as_ref()),
            )?;
            extract_pixels(&fresh, page_number, index)?
        };
        encode_png(pixels)
    }
}

/// The pixels of image `index` on page `page_number` of `document`, a
/// parse no caller holds. Caller holds the PDFium guard.
fn extract_pixels(
    document: &PdfiumDocument<'_>,
    page_number: usize,
    index: usize,
) -> Result<image::RgbaImage, PdfError> {
    let page = pdfium::page_at(document, page_number)?;
    let mut seen = 0usize;
    let mut pixels = None;
    each_image(&page, &mut |image, placement| {
        if seen < index {
            seen += 1;
            return Ok(true);
        }
        pixels = Some(decode(document, image, &placement, page_number, index)?);
        Ok(false)
    })?;
    pixels.ok_or_else(|| {
        PdfError::invalid(format!(
            "page {page_number} has no image {index}; it draws {seen} (images lists them)"
        ))
    })
}

/// One image's pixels at its stored size: the rendered read, mask applied,
/// when it is drawn axis-aligned; the raw read otherwise. Refused past
/// `limits.max_image_pixels` before either decodes.
fn decode(
    document: &PdfiumDocument<'_>,
    image: &PdfPageImageObject<'_>,
    placement: &Placement,
    page_number: usize,
    index: usize,
) -> Result<image::RgbaImage, PdfError> {
    let (width, height) = stored_size(image)?;
    let limit = PdfLimits::CURRENT.max_image_pixels;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limit {
        return Err(PdfError::new(
            PdfErrorKind::LimitExceeded,
            format!(
                "extract_image refused: image {index} on page {page_number} is {width} x \
                 {height} = {pixels} pixels; the limit (limits.max_image_pixels) is {limit}."
            ),
        ));
    }
    let decoded = if placement.axis_aligned {
        image.get_processed_image(document)
    } else {
        image.get_raw_image()
    }
    .map_err(|error| {
        PdfError::backend(format!(
            "Could not decode image {index} on page {page_number}: {error}"
        ))
    })?;
    Ok(decoded.into_rgba8())
}

/// PNG bytes of `pixels`, dropping the alpha channel when every pixel is
/// opaque.
fn encode_png(pixels: image::RgbaImage) -> Result<Vec<u8>, PdfError> {
    let image = if pixels.pixels().all(|pixel| pixel.0[3] == u8::MAX) {
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(pixels).into_rgb8())
    } else {
        image::DynamicImage::ImageRgba8(pixels)
    };
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|error| PdfError::backend(format!("Could not encode the image: {error}")))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{assemble_pdf, pdfium_or_skip, stream, TestAssets};
    use crate::{PdfOperation, PdfTransaction, StampImageOp};
    use std::sync::Arc;

    fn generated(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/pdf/generated")
                .join(name),
        )
        .unwrap()
    }

    fn decoded(png: &[u8]) -> image::DynamicImage {
        assert!(
            png.starts_with(b"\x89PNG\r\n\x1a\n"),
            "extract_image returns PNG"
        );
        image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap()
    }

    /// scan.pdf's one image: listed with its page box, stored size and
    /// filter, and extracted as a PNG whose pixels are the four quadrants
    /// the generator wrote, exactly, with no alpha channel.
    #[test]
    fn scan_lists_its_four_colour_image_and_extracts_the_exact_quadrants() {
        let Some(document) = pdfium_or_skip(PdfDocument::open(generated("scan.pdf")), "open")
        else {
            return;
        };
        let images = document.images(1).unwrap();
        assert_eq!(
            images,
            [PdfImageInfo {
                page: 1,
                index: 0,
                bbox: [0.0, 0.0, 300.0, 400.0],
                width_px: 30,
                height_px: 40,
                filters: vec!["FlateDecode".to_string()],
                extract_keeps_mask: true,
            }]
        );
        let png = decoded(&document.extract_image(1, 0).unwrap());
        assert_eq!(png.color(), image::ColorType::Rgb8);
        let png = png.to_rgb8();
        assert_eq!(png.dimensions(), (30, 40));
        for (x, y, pixel) in png.enumerate_pixels() {
            let expected = match (x < 15, y < 20) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 255, 0],
                (true, false) => [0, 0, 255],
                (false, false) => [255, 255, 0],
            };
            assert_eq!(pixel.0, expected, "({x}, {y})");
        }
        assert_eq!(document.bytes().unwrap(), generated("scan.pdf").as_slice());
    }

    /// A page drawing one image inside a scaled form XObject and one turned
    /// a quarter: the first is listed at its place on the page, through the
    /// form's placement and `/Matrix`; the turned one extracts as stored,
    /// its left half red, and says it keeps no mask.
    #[test]
    fn images_in_forms_and_turned_images_are_listed_where_the_page_draws_them() {
        let pixels = ("FF0000".repeat(2) + &"0000FF".repeat(2)).repeat(2);
        let form = "q 40 0 0 20 10 10 cm /Im1 Do Q";
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /XObject << /Fm1 5 0 R /Im2 6 0 R >> >> >>"
                .to_string(),
            stream("q 1 0 0 1 100 500 cm /Fm1 Do Q q 0 50 -80 0 400 100 cm /Im2 Do Q"),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 200 200] /Matrix [2 0 0 2 0 0] \
                 /Resources << /XObject << /Im1 6 0 R >> >> /Length {} >>\nstream\n{form}\n\
                 endstream",
                form.len()
            ),
            format!(
                "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceRGB \
                 /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length {} >>\nstream\n{pixels}>\n\
                 endstream",
                pixels.len() + 1
            ),
        ]);
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let images = document.images(1).unwrap();
        assert_eq!(images.len(), 2, "{images:?}");
        assert_eq!(images[0].bbox, [120.0, 520.0, 200.0, 560.0]);
        assert!(images[0].extract_keeps_mask);
        assert_eq!(images[1].bbox, [320.0, 100.0, 400.0, 150.0]);
        assert!(!images[1].extract_keeps_mask);
        for index in 0..2 {
            let png = decoded(&document.extract_image(1, index).unwrap()).to_rgb8();
            assert_eq!(png.dimensions(), (4, 2), "image {index}");
            assert_eq!(png.get_pixel(0, 0).0, [255, 0, 0], "image {index}");
            assert_eq!(png.get_pixel(3, 1).0, [0, 0, 255], "image {index}");
        }
        let error = document.extract_image(1, 2).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("it draws 2"), "{error}");
        for page in [0, 2] {
            assert_eq!(
                document.images(page).unwrap_err().kind,
                PdfErrorKind::InvalidRequest
            );
            assert_eq!(
                document.extract_image(page, 0).unwrap_err().kind,
                PdfErrorKind::InvalidRequest
            );
        }
    }

    /// A logo stamped from a PNG with a transparent half comes back out
    /// with that transparency: the round trip `stamp_image` and
    /// `extract_image` make for reuse.
    #[test]
    fn a_transparent_logo_round_trips_through_stamp_and_extract() {
        let logo = image::RgbaImage::from_fn(40, 20, |x, _| {
            image::Rgba(if x < 20 {
                [0, 0, 255, 0]
            } else {
                [255, 0, 0, 255]
            })
        });
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(logo)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let hooks = TestAssets([("logo.png".to_string(), png)].into());
        let Some(document) = pdfium_or_skip(
            PdfDocument::open_with_hooks(
                crate::test_support::text_pdf("Logo", "Body"),
                Arc::new(hooks),
            ),
            "open",
        ) else {
            return;
        };
        let (output, receipt) = document
            .apply(&PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![PdfOperation::StampImage(StampImageOp {
                    page: 1,
                    rect: [300.0, 300.0, 380.0, 340.0],
                    asset: "logo.png".to_string(),
                    preserve_aspect: true,
                })],
            })
            .unwrap();
        assert!(receipt.verification.passed, "{receipt:#?}");
        let images = output.images(1).unwrap();
        assert_eq!(images.len(), 1);
        assert!(images[0].extract_keeps_mask);
        let back = decoded(&output.extract_image(1, 0).unwrap());
        assert_eq!(back.color(), image::ColorType::Rgba8);
        let back = back.to_rgba8();
        assert_eq!(back.dimensions(), (40, 20));
        assert_eq!(back.get_pixel(5, 10).0[3], 0, "the transparent half");
        assert_eq!(back.get_pixel(30, 10).0, [255, 0, 0, 255]);
    }

    /// An image whose dictionary claims 30 megapixels is listed at that
    /// size and refused by extraction before anything decodes.
    #[test]
    fn an_image_over_the_pixel_limit_is_listed_but_not_extracted() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /XObject << /Im1 5 0 R >> >> >>"
                .to_string(),
            stream("q 600 0 0 500 0 0 cm /Im1 Do Q"),
            "<< /Type /XObject /Subtype /Image /Width 6000 /Height 5000 /ColorSpace /DeviceGray \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length 3 >>\nstream\nFF>\nendstream"
                .to_string(),
        ]);
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let images = document.images(1).unwrap();
        assert_eq!((images[0].width_px, images[0].height_px), (6000, 5000));
        let error = document.extract_image(1, 0).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded, "{error}");
        assert!(error.message.contains("limits.max_image_pixels"), "{error}");
    }
}
