//! SVG string → PNG bytes, via usvg + resvg + tiny-skia.
//!
//! No window, no process, no network, no system font lookup — which is why
//! this runs identically inside `cargo test`, inside a Routines background
//! run, and on a CI runner with no GUI session.

use resvg::tiny_skia;
use resvg::usvg;

use super::fonts::bundled_database;
use super::tokens::{CELL_FONT_SIZE_PX, FONT_FAMILY};

/// Byte cap for the attached PNG. The same 3 MiB `artifact_verify` already
/// uses for its render previews.
pub const PNG_CAP_BYTES: usize = 3 * 1024 * 1024;

#[derive(Debug)]
pub struct Raster {
    pub png: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
}

/// Rasterize at exactly `scale`.
pub fn rasterize(svg: &str, scale: f64) -> Result<Raster, String> {
    let options = usvg::Options {
        font_family: FONT_FAMILY.to_string(),
        font_size: CELL_FONT_SIZE_PX as f32,
        fontdb: bundled_database(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &options)
        .map_err(|error| format!("Could not parse the generated SVG: {error}"))?;
    let size = tree.size();
    let width = (size.width() as f64 * scale).round().max(1.0) as u32;
    let height = (size.height() as f64 * scale).round().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| format!("Could not allocate a {width}x{height} pixmap."))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale as f32, scale as f32),
        &mut pixmap.as_mut(),
    );
    let png = pixmap
        .encode_png()
        .map_err(|error| format!("Could not encode the render as PNG: {error}"))?;
    Ok(Raster {
        png,
        width_px: width,
        height_px: height,
        scale,
    })
}

/// Rasterize, and if the PNG blows the byte cap, re-encode ONCE at a lower
/// scale before failing loudly. Silently returning an over-cap image would
/// mean the attach step drops it and the agent never learns why.
pub fn rasterize_within_cap(svg: &str, scale: f64, cap_bytes: usize) -> Result<Raster, String> {
    let first = rasterize(svg, scale)?;
    if first.png.len() <= cap_bytes {
        return Ok(first);
    }
    // Area scales with the square of `scale`, so target the ratio directly.
    let retry_scale =
        (scale * (cap_bytes as f64 / first.png.len() as f64).sqrt()).max(super::layout::MIN_SCALE);
    let second = rasterize(svg, retry_scale)?;
    if second.png.len() <= cap_bytes {
        return Ok(second);
    }
    Err(format!(
        "Render is {} bytes at scale {scale:.2} and still {} bytes at scale {retry_scale:.2}, \
         above the {cap_bytes}-byte cap. Narrow 'range' or pass a smaller 'scale'.",
        first.png.len(),
        second.png.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40" viewBox="0 0 100 40"><rect x="0" y="0" width="100" height="40" fill="#ffffff"/><text x="12" y="26" font-family="JetBrains Mono" font-size="12" fill="#000000">Revenue</text></svg>"##;

    #[test]
    fn rasterizes_to_a_real_png_at_the_requested_scale() {
        let raster = rasterize(SVG, 2.0).expect("rasterizes");
        assert_eq!((raster.width_px, raster.height_px), (200, 80));
        assert_eq!(&raster.png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn rasterization_is_byte_identical_across_runs() {
        // The determinism gate. Fonts come only from `load_font_data`, so
        // the same SVG must produce the same bytes every time and on every
        // platform — that is what makes the goldens meaningful.
        let first = rasterize(SVG, 1.0).expect("rasterizes");
        let second = rasterize(SVG, 1.0).expect("rasterizes");
        assert_eq!(first.png, second.png);
    }

    #[test]
    fn text_actually_paints_rather_than_silently_dropping() {
        // A missing font resolves to no glyphs and a blank image, which
        // would make every golden a picture of nothing.
        let raster = rasterize(SVG, 1.0).expect("rasterizes");
        let dark = raster.png.len();
        let blank = rasterize(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40" viewBox="0 0 100 40"><rect x="0" y="0" width="100" height="40" fill="#ffffff"/></svg>"##,
            1.0,
        )
        .expect("rasterizes");
        assert!(
            dark > blank.png.len(),
            "the text-bearing render ({dark} bytes) must carry more information than a blank one \
             ({} bytes); equal size means the font did not resolve",
            blank.png.len()
        );
    }

    #[test]
    fn an_over_cap_render_retries_smaller_then_fails_loudly() {
        // A cap of 1 byte can never be met, so this proves the loud failure
        // path rather than a silent oversize return.
        let error = rasterize_within_cap(SVG, 1.0, 1).expect_err("fails loudly");
        assert!(error.contains("above the 1-byte cap"), "{error}");
        assert!(error.contains("Narrow 'range'"), "{error}");
        // A generous cap returns the first attempt untouched.
        let raster = rasterize_within_cap(SVG, 1.0, PNG_CAP_BYTES).expect("fits");
        assert_eq!(raster.scale, 1.0);
    }
}
