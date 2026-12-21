//! Human-triggered chart export. Native save panels avoid WKWebView's blob
//! download delegate, which can deadlock the macOS UI. No caller-selected path
//! is accepted over IPC: the user chooses it in the native panel.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

const MAX_CHART_PNG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChartExportPngRequest {
    pub title: String,
    pub png_base64: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartExportPngResponse {
    pub path: String,
    pub size_bytes: usize,
}

#[tauri::command]
pub async fn chart_export_png(
    app: AppHandle,
    request: ChartExportPngRequest,
) -> Result<Option<ChartExportPngResponse>, String> {
    let directory = app.path().download_dir().ok();
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = decode_png(&request.png_base64)?;
        let mut dialog = app
            .dialog()
            .file()
            .set_title("Export chart as PNG")
            .set_file_name(default_filename(&request.title))
            .add_filter("PNG image", &["png"]);
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }
        let Some(chosen) = dialog.blocking_save_file() else {
            return Ok(None);
        };
        let path = chosen
            .into_path()
            .map_err(|error| format!("Save location must be a local path: {error}"))?;
        let path = png_path(path)?;
        write_png(&path, &bytes)?;
        Ok(Some(ChartExportPngResponse {
            path: path.to_string_lossy().into_owned(),
            size_bytes: bytes.len(),
        }))
    })
    .await
    .map_err(|error| format!("Chart export worker failed: {error}"))?
}

fn default_filename(title: &str) -> String {
    let name: String = title
        .chars()
        .take(60)
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim_matches([' ', '.']);
    let name = if name.is_empty() { "Chart" } else { name };
    // Prefixing also avoids Windows reserved device basenames.
    format!("Chart - {name}.png")
}

fn decode_png(encoded: &str) -> Result<Vec<u8>, String> {
    if encoded.len() > MAX_CHART_PNG_BYTES.div_ceil(3) * 4 {
        return Err("Chart PNG exceeds the 8 MiB export limit".into());
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|error| format!("Invalid PNG encoding: {error}"))?;
    if bytes.is_empty() || bytes.len() > MAX_CHART_PNG_BYTES {
        return Err("Chart PNG must be nonempty and at most 8 MiB".into());
    }
    if image::guess_format(&bytes).ok() != Some(ImageFormat::Png) {
        return Err("Chart export requires PNG image bytes".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(100 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| format!("Invalid chart PNG: {error}"))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 25_000_000 {
        return Err("Chart PNG exceeds the 25-megapixel export limit".into());
    }
    limits
        .reserve(decoder.total_bytes())
        .map_err(|error| format!("Chart PNG decode limit: {error}"))?;
    decoder
        .set_limits(limits)
        .map_err(|error| format!("Chart PNG decode limit: {error}"))?;
    DynamicImage::from_decoder(decoder).map_err(|error| format!("Invalid chart PNG: {error}"))?;
    Ok(bytes)
}

fn png_path(path: PathBuf) -> Result<PathBuf, String> {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => {}
        _ => return Err("Choose a file name ending in .png".into()),
    }
    Ok(path)
}

fn write_png(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("The export needs a destination folder")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("Could not create chart export: {error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("Could not write chart export: {error}"))?;
    file.as_file()
        .sync_all()
        .map_err(|error| format!("Could not finish chart export: {error}"))?;
    // The native save panel owns overwrite confirmation. Publish only a
    // completed image, so a failed write cannot truncate an existing file.
    file.persist(path)
        .map_err(|error| format!("Could not save chart PNG: {error}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let image = image::RgbImage::new(3, 2);
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn validated_png_saves_exact_bytes_and_replaces_only_after_completion() {
        let bytes = png();
        assert_eq!(decode_png(&STANDARD.encode(&bytes)).unwrap(), bytes);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chart.png");
        std::fs::write(&path, b"previous version").unwrap();
        write_png(&path, &bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn corrupt_non_png_and_oversized_payloads_refuse() {
        assert!(decode_png("not base64!").is_err());
        assert!(decode_png(&STANDARD.encode(b"not png")).is_err());
        assert!(decode_png(&STANDARD.encode(&png()[..35])).is_err());
        assert!(
            decode_png(&"A".repeat(MAX_CHART_PNG_BYTES.div_ceil(3) * 4 + 1))
                .unwrap_err()
                .contains("8 MiB")
        );
    }

    #[test]
    fn dialog_names_and_extensions_are_safe() {
        assert_eq!(
            default_filename("../META: growth"),
            "Chart - -META- growth.png"
        );
        assert_eq!(default_filename("NUL"), "Chart - NUL.png");
        assert!(default_filename(&"😀".repeat(100)).len() < 256);
        assert!(png_path(PathBuf::from("chart")).is_err());
        assert!(png_path(PathBuf::from("chart.jpg")).is_err());
    }

    #[test]
    fn frontend_contract_and_byte_limit_match() {
        let source = include_str!("../../../src/lib/ipc/chartExport.ts");
        assert!(source.contains("export const MAX_CHART_PNG_BYTES = 8 * 1024 * 1024;"));
        assert_eq!(MAX_CHART_PNG_BYTES, 8 * 1024 * 1024);
        for key in ["title", "pngBase64", "path", "sizeBytes"] {
            assert!(source.contains(&format!("{key}:")), "{key}");
        }
        let json = serde_json::to_value(ChartExportPngRequest {
            title: "Chart".into(),
            png_base64: "AA==".into(),
        })
        .unwrap();
        assert_eq!(json["pngBase64"], "AA==");
        assert!(serde_json::from_value::<ChartExportPngRequest>(
            serde_json::json!({"title":"Chart","pngBase64":"AA==","path":"arbitrary.png"})
        )
        .is_err());
    }
}
