//! Small host-side PNG/JPEG preview loader. Pixels remain in the original
//! file; Workbench persists only its normal file-backed session metadata.

use std::io::{Cursor, Read};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::security::sandbox::{FileOperation, SandboxedFs};

const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg"];

pub(crate) fn is_image_extension(extension: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&extension)
}

pub(crate) struct ImagePreview {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// How much of the image the host decodes before returning its bytes.
#[derive(Clone, Copy)]
pub(crate) enum ImageCheck {
    /// Signature, header dimensions and the decode-allocation limit only.
    /// For re-serving a file whose pixels the webview decodes itself.
    Header,
    /// The header checks plus a full pixel decode, run once at import
    /// before the file becomes a durable session.
    FullDecode,
}

pub(crate) fn read(path: &str, check: ImageCheck) -> Result<ImagePreview, String> {
    // A direct user-open has no agent workspace allowlist, but the normal
    // credential blocklist still applies, including symlink resolution.
    let path = SandboxedFs::unrestricted().authorize(path, FileOperation::Read)?;
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !is_image_extension(&extension) {
        return Err("Image preview supports PNG and JPEG files.".into());
    }
    let file = std::fs::File::open(&path).map_err(|error| {
        format!(
            "Could not open image: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("Could not inspect image: {error}"))?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_IMAGE_BYTES {
        return Err("Image preview requires a nonempty file of at most 32 MiB.".into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read image: {error}"))?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err("Image preview exceeds the 32 MiB file limit.".into());
    }
    validate(bytes, &extension, check)
}

fn validate(bytes: Vec<u8>, extension: &str, check: ImageCheck) -> Result<ImagePreview, String> {
    let expected = if extension == "png" {
        ImageFormat::Png
    } else {
        ImageFormat::Jpeg
    };
    if image::guess_format(&bytes).ok() != Some(expected) {
        return Err("Image contents do not match the PNG/JPEG file extension.".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), expected);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| format!("Could not decode image: {error}"))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err("Image preview exceeds the 40-megapixel limit.".into());
    }
    limits
        .clone()
        .reserve(decoder.total_bytes())
        .map_err(|error| format!("Image preview decode limit: {error}"))?;
    decoder
        .set_limits(limits)
        .map_err(|error| format!("Image preview decode limit: {error}"))?;
    match check {
        ImageCheck::Header => drop(decoder),
        // The full decode rejects a truncated or corrupt PNG. It does not
        // reject a truncated JPEG: the image crate runs zune-jpeg in
        // non-strict mode, which fills the missing scan with gray and
        // returns Ok, so a cut-off JPEG imports and shows a gray tail.
        ImageCheck::FullDecode => {
            DynamicImage::from_decoder(decoder)
                .map_err(|error| format!("Could not decode image: {error}"))?;
        }
    }
    Ok(ImagePreview {
        bytes,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise, so the compressed pixel data dominates the file
    /// and a cut at 60% lands inside it rather than in the headers.
    fn noisy_image(format: ImageFormat) -> Vec<u8> {
        let mut state = 0x9e37_79b9_u32;
        let image = image::RgbImage::from_fn(64, 64, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, r, g, b] = state.to_le_bytes();
            image::Rgb([r, g, b])
        });
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image)
            .write_to(&mut encoded, format)
            .unwrap();
        encoded.into_inner()
    }

    fn cut(bytes: &[u8]) -> Vec<u8> {
        bytes[..bytes.len() * 6 / 10].to_vec()
    }

    #[test]
    fn preview_reads_png_and_jpeg_without_reencoding() {
        for (extension, format) in [("png", ImageFormat::Png), ("jpg", ImageFormat::Jpeg)] {
            let mut encoded = Cursor::new(Vec::new());
            DynamicImage::new_rgb8(9, 7)
                .write_to(&mut encoded, format)
                .unwrap();
            let bytes = encoded.into_inner();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(format!("flyer.{extension}"));
            std::fs::write(&path, &bytes).unwrap();
            for check in [ImageCheck::Header, ImageCheck::FullDecode] {
                let result = read(path.to_str().unwrap(), check).unwrap();
                assert_eq!((result.width, result.height), (9, 7));
                assert_eq!(result.bytes, bytes);
            }
        }
    }

    #[test]
    fn preview_rejects_disguised_files() {
        let png = noisy_image(ImageFormat::Png);
        for check in [ImageCheck::Header, ImageCheck::FullDecode] {
            assert!(validate(b"<html>not an image</html>".to_vec(), "png", check).is_err());
            assert!(validate(png.clone(), "jpg", check).is_err());
        }
    }

    /// Import pays for the pixel decode once; re-serving the file to the
    /// webview stops at the header.
    #[test]
    fn import_rejects_a_truncated_png_that_the_header_check_serves() {
        let truncated = cut(&noisy_image(ImageFormat::Png));
        assert!(validate(truncated.clone(), "png", ImageCheck::FullDecode).is_err());
        let served = validate(truncated, "png", ImageCheck::Header).unwrap();
        assert_eq!((served.width, served.height), (64, 64));
    }

    /// Pins the lenient JPEG path the FullDecode comment describes. An
    /// image or zune-jpeg upgrade that turns strict fails here instead of
    /// silently changing what imports.
    #[test]
    fn full_decode_accepts_a_truncated_jpeg_with_a_gray_tail() {
        let truncated = cut(&noisy_image(ImageFormat::Jpeg));
        let preview = validate(truncated.clone(), "jpg", ImageCheck::FullDecode).unwrap();
        assert_eq!((preview.width, preview.height), (64, 64));
        let pixels = image::load_from_memory_with_format(&truncated, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        assert_eq!(pixels.get_pixel(63, 63), &image::Rgb([128, 128, 128]));
    }

    #[test]
    fn preview_keeps_secret_paths_blocked() {
        let path = dirs::home_dir().unwrap().join(".ssh/flyer.png");
        assert!(read(path.to_str().unwrap(), ImageCheck::Header)
            .err()
            .unwrap()
            .contains("Access denied"));
    }

    #[test]
    fn preview_rejects_oversized_files_before_reading_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oversized.png");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        assert!(read(path.to_str().unwrap(), ImageCheck::Header)
            .err()
            .unwrap()
            .contains("32 MiB"));
    }
}
