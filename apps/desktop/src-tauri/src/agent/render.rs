//! The shared verb seam for `render(artifact, region?) -> image`.
//!
//! Every substrate that can show a model what it just built produces a
//! [`RenderedImage`]; only the producer differs. Spreadsheets rasterize the
//! live projection (spreadsheet/render), PDFs already render through the
//! GlassPDF adapter (`glass_pdf::render_page_png_to`), and HTML/decks will
//! come from the pinned headless-Chromium pipeline that also serves
//! HTML->PDF export — one renderer, two consumers.
//!
//! Deliberately NOT one `artifact_render` tool. Folding every substrate
//! into a single schema today would mean mutually exclusive
//! `modelId`/`path`/`slideIndex` fields, and the model would guess. One
//! verb per substrate, one shared result type, one shared attach path;
//! revisit a unifying tool once three adapters exist and their inputs have
//! actually converged.

use std::path::Path;

use super::tools::{image_media_type, read_image_content};

/// Cap for render preview images attached to a tool result. Shared with
/// `artifact_verify`, which has been attaching page renders at this size
/// since before this seam existed.
pub(crate) const RENDER_IMAGE_CAP_BYTES: u64 = 3 * 1024 * 1024;

/// Load a rendered preview into an attachable image, or degrade quietly to
/// `None`.
///
/// Quietly is the point: the typed half of a render result is the more
/// valuable half, so an over-cap or unreadable PNG must not fail the tool
/// and throw away facts the model could have used.
///
/// The result TYPES stay per-substrate — a spreadsheet render reports
/// truncated cells, a deck render reports slide numbers, and forcing both
/// into one struct today would invent fields neither needs. What is shared
/// is this: the byte cap, the loader, and the degrade behaviour.
pub(crate) fn attach_render_image(png_path: &str) -> Option<Vec<crate::llm::ImageContent>> {
    let path = Path::new(png_path);
    let media_type = image_media_type(path)?;
    if media_type != "image/png" {
        return None;
    }
    match read_image_content(path, media_type, RENDER_IMAGE_CAP_BYTES) {
        Ok(attachment) => Some(vec![attachment.image]),
        Err(error) => {
            tracing::debug!("Render PNG not attached: {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensionless_png_bytes_keep_the_existing_attachment_behavior() {
        let dir = std::env::temp_dir().join("glasswork_render_seam_test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("preview.png");
        // An unreadable dimension header must not change attachment behavior:
        // the renderer's typed facts remain separate from this byte loader.
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").expect("write png");
        let images = attach_render_image(&path.display().to_string()).expect("attached");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/png");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_producer_and_the_attacher_agree_on_the_byte_cap() {
        // The spreadsheet rasterizer re-encodes once and then fails loudly
        // at its own cap. If that cap were the larger of the two, a render
        // would "succeed" and then be silently dropped here — the model
        // would be told to look at an image it never received.
        assert_eq!(
            crate::spreadsheet::render::raster::PNG_CAP_BYTES as u64,
            RENDER_IMAGE_CAP_BYTES
        );
    }

    #[test]
    fn a_missing_or_non_png_render_degrades_quietly() {
        // Never an error: the typed facts are still worth returning.
        assert!(attach_render_image("/nope/missing.png").is_none());
        assert!(attach_render_image("/nope/render.svg").is_none());
        assert!(attach_render_image("/nope/render").is_none());
    }
}
