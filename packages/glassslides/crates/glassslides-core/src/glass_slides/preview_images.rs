//! Per-render media budget. Large decks do not lose their later pictures:
//! only media shown on the requested slide is inflated and encoded.
use super::limits::{
    IMAGE_PREVIEW_BUDGET_BYTES, IMAGE_PREVIEW_BUDGET_PIXELS, MAX_IMAGE_PREVIEW_BYTES,
    MAX_IMAGE_PREVIEW_EDGE_PIXELS, MAX_IMAGE_PREVIEW_PIXELS, MIB,
};
use base64::Engine as _;
use std::io::{Cursor, Read};

pub(super) struct PreviewImages<'a> {
    source: &'a [u8],
    archive: Option<zip::ZipArchive<Cursor<&'a [u8]>>>,
    bytes_left: usize,
    pixels_left: u64,
}

impl<'a> PreviewImages<'a> {
    pub(super) fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            archive: None,
            bytes_left: IMAGE_PREVIEW_BUDGET_BYTES,
            pixels_left: IMAGE_PREVIEW_BUDGET_PIXELS,
        }
    }

    pub(super) fn load(&mut self, part: &str, cached: Option<&str>) -> Result<String, String> {
        let budget_error = || {
            format!(
                "Slide exceeds its {} MiB image preview budget or an image exceeds {} MiB; original media is retained",
                IMAGE_PREVIEW_BUDGET_BYTES / MIB, MAX_IMAGE_PREVIEW_BYTES / MIB
            )
        };
        let bytes = if let Some(cached) = cached {
            // A cached picture must not scan the whole ZIP directory on
            // every render. Decode its bounded payload to check dimensions
            // against this slide's budget; the SVG reuses the encoded URL.
            let (_, payload) = cached.split_once(',').ok_or("Invalid cached image")?;
            if payload.len() > self.bytes_left.min(MAX_IMAGE_PREVIEW_BYTES).div_ceil(3) * 4 {
                return Err(budget_error());
            }
            super::BASE64
                .decode(payload)
                .map_err(|error| error.to_string())?
        } else {
            if self.archive.is_none() {
                self.archive = Some(
                    zip::ZipArchive::new(Cursor::new(self.source))
                        .map_err(|error| error.to_string())?,
                );
            }
            let mut entry = self
                .archive
                .as_mut()
                .expect("initialized on first media read")
                .by_name(part)
                .map_err(|error| error.to_string())?;
            let size = usize::try_from(entry.size()).map_err(|_| "Image size is too large")?;
            if size > MAX_IMAGE_PREVIEW_BYTES || size > self.bytes_left {
                return Err(budget_error());
            }
            let mut bytes = Vec::with_capacity(size);
            entry
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            bytes
        };
        let size = bytes.len();
        if size > MAX_IMAGE_PREVIEW_BYTES || size > self.bytes_left {
            return Err(budget_error());
        }
        let (mime, format) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            ("image/png", image::ImageFormat::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            ("image/jpeg", image::ImageFormat::Jpeg)
        } else {
            return Err("Image format is retained but unavailable in the preview".into());
        };
        let (width, height) = image::ImageReader::with_format(Cursor::new(&bytes), format)
            .into_dimensions()
            .map_err(|error| error.to_string())?;
        let pixels = u64::from(width) * u64::from(height);
        if width == 0
            || height == 0
            || width > MAX_IMAGE_PREVIEW_EDGE_PIXELS
            || height > MAX_IMAGE_PREVIEW_EDGE_PIXELS
            || pixels > MAX_IMAGE_PREVIEW_PIXELS
            || pixels > self.pixels_left
        {
            return Err(format!(
                "Slide exceeds its {IMAGE_PREVIEW_BUDGET_PIXELS}-pixel image preview budget or an image exceeds its dimensions limit; original media is retained"
            ));
        }
        self.bytes_left -= size;
        self.pixels_left -= pixels;
        Ok(cached
            .map(str::to_owned)
            .unwrap_or_else(|| format!("data:{mime};base64,{}", super::BASE64.encode(bytes))))
    }
}
