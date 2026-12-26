use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};

use crate::glass_pdf::PdfHooks;
use std::sync::Arc;

const CHUNK_TARGET_WORDS: usize = 220;
const CHUNK_OVERLAP_WORDS: usize = 40;

static RESOURCE_DIR: OnceCell<PathBuf> = OnceCell::new();

/// Give the GlassPDF core, which owns the binding, GlassWork's library
/// locations before any PDF is opened: the dev override, pdfium-render's
/// variable, the exe-relative and dev-checkout layouts, and the bundled
/// layout under Tauri's resource directory when app setup has one (it is
/// recorded once, so lookup needs no AppHandle). The core searches them
/// before its own environment variable and the system library. No effect
/// once PDFium is bound.
pub(crate) fn configure_pdfium(resource_dir: Option<PathBuf>) {
    if let Some(dir) = resource_dir {
        let _ = RESOURCE_DIR.set(dir);
    }
    crate::glass_pdf::configure_library_candidates(pdfium_library_candidates());
}

/// Tests never run app setup, so this hands the core the same locations
/// (`GLASSWORK_PDFIUM_LIB_DIR`, the dev checkout's `resources/pdfium/`)
/// when the test binary starts, before any test can bind. Without it every
/// PDF test here binds only through the core's own variable and skips on a
/// checkout where the app finds PDFium.
#[cfg(test)]
#[ctor::ctor]
fn configure_pdfium_before_tests() {
    configure_pdfium(None);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedDocument {
    pub text: String,
    pub blocks: Vec<ParsedDocumentBlock>,
    pub chunks: Vec<ParsedDocumentChunk>,
    pub spans: Vec<ParsedTextSpan>,
    pub ocr_confidence: Option<f32>,
    pub telemetry: ParsedDocumentTelemetry,
}

impl ParsedDocument {
    pub(crate) fn has_text_layer(&self) -> bool {
        self.spans.iter().any(|span| span.bbox.is_some())
    }

    /// The extraction summary a Grounded Research source stores
    /// (`extraction_quality`), including why the GlassPDF core did not
    /// serve a PDF the fallback read. Both indexing paths store this one
    /// shape.
    pub(crate) fn extraction_quality(&self) -> serde_json::Value {
        json!({
            "pages": self.telemetry.pages,
            "chars": self.telemetry.chars,
            "estimatedTokens": self.telemetry.est_tokens,
            "blocks": self.blocks.len(),
            "chunks": self.chunks.len(),
            "spans": self.spans.len(),
            "hasTextLayer": self.has_text_layer(),
            "ocrConfidence": self.ocr_confidence,
            "fallbackReason": self.telemetry.fallback_reason,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedDocumentChunk {
    pub index: i64,
    pub text: String,
    pub page_number: Option<i64>,
    pub start_char: usize,
    pub end_char: usize,
    pub bbox: Option<[f32; 4]>,
    pub anchor_json: serde_json::Value,
    pub heading_path: Vec<String>,
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedDocumentBlock {
    pub block_index: i64,
    pub kind: String,
    pub text: String,
    pub start_char: usize,
    pub end_char: usize,
    pub page_number: Option<i64>,
    pub bbox: Option<[f32; 4]>,
    pub anchor_json: serde_json::Value,
    pub heading_path: Vec<String>,
    pub confidence: Option<f32>,
}

/// A positioned run of a parsed PDF's text. From the GlassPDF core, each is
/// one of the reader's own text spans (`PdfPageContent::text_spans`), so the
/// chunk and block boxes built from them, which citations highlight, are
/// unions of boxes the reader selects.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedTextSpan {
    pub text: String,
    pub page_number: Option<i64>,
    pub start_char: usize,
    pub end_char: usize,
    pub bbox: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedDocumentTelemetry {
    pub backend: String,
    pub pages: usize,
    pub chars: usize,
    pub est_tokens: usize,
    /// Why the GlassPDF core did not serve a PDF whose text came from the
    /// Poppler/Tesseract fallback that `backend` names: PDFium missing, a
    /// file it refused, or no text layer to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

pub(crate) async fn parse_local_document(path: &str) -> Result<ParsedDocument, String> {
    let lower = path.to_lowercase();
    if lower.ends_with(".pdf") {
        return parse_pdf_document_sync(Path::new(path), &crate::glass_pdf::hooks_for(None));
    }

    if lower.ends_with(".docx") {
        let extraction = super::extract_docx_document(path)?;
        let mut parsed = parsed_document_from_text(extraction.text, extraction.backend, 0, None);
        if extraction.table_scope_unknown {
            for chunk in &mut parsed.chunks {
                chunk.anchor_json["nativeTableScopeUnknown"] = json!(true);
            }
        }
        return Ok(parsed);
    }
    let text = super::extract_local_document_fallback(path).await?;
    Ok(parsed_document_from_text(text, "fallback", 0, None))
}

/// Workroom's PDF text: the GlassPDF core's text layers, cited through the
/// reader's own spans. When the core cannot serve (no PDFium, a file it
/// refuses, or no text layer) the Poppler/Tesseract fallback runs, each
/// tool only if it is installed, and the result names the backend that
/// served and why the core did not. `hooks` are checked before each page;
/// a cancelled read returns that and never falls back.
pub(crate) fn parse_pdf_document_sync(
    path: &Path,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<ParsedDocument, String> {
    // A file the host cannot open is unreadable to every backend: say so
    // once instead of running each fallback into the same refusal.
    if path.exists() {
        std::fs::File::open(path).map_err(|error| {
            format!(
                "Could not open PDF {}: {}",
                path.display(),
                crate::utils::describe_read_error(&error)
            )
        })?;
    }
    let reason = match parse_pdf_with_glasspdf(path, hooks.as_ref()) {
        Ok(parsed) => return Ok(parsed),
        Err(reason) => reason,
    };
    if hooks.is_cancelled() {
        return Err(format!("PDF text extraction stopped: {reason}"));
    }
    tracing::warn!(
        "GlassPDF could not extract {}; falling back to Poppler/Tesseract: {reason}",
        path.display()
    );
    let fallback = super::extract_pdf_text_fallback_with_backend(&path.to_string_lossy())
        .map_err(|error| format!("{error}. GlassPDF did not serve it either: {reason}"))?;
    let mut parsed = parsed_document_with_spans(
        fallback.text,
        fallback.backend,
        fallback.pages.unwrap_or(0),
        fallback.ocr_confidence,
        fallback.page_spans,
    );
    parsed.telemetry.fallback_reason = Some(reason);
    Ok(parsed)
}

/// The first `max_pages` pages (all of them when `None`), for OCR, through
/// the GlassPDF adapter's fixed-width PNG render.
pub(super) fn render_pdf_pages_to_png(
    path: &Path,
    output_dir: &Path,
    max_pages: Option<usize>,
) -> Result<Vec<crate::glass_pdf::PdfRenderedPng>, String> {
    let document = crate::glass_pdf::open_file(path)?;
    let page_count = max_pages
        .map(|limit| document.page_count().min(limit))
        .unwrap_or(document.page_count());
    (1..=page_count)
        .map(|page_number| {
            crate::glass_pdf::write_page_png(&document, path, page_number, output_dir)
                .map_err(String::from)
        })
        .collect()
}

/// Each page's text layer from the GlassPDF core, behind a `[page N]`
/// marker, with the reader's spans for that page placed in the joined text.
/// PDFium's `\r\n` line breaks become `\n\n`, one character for one, so
/// the spans' offsets hold. Fails when the core cannot read the file or
/// finds no text on any page.
fn parse_pdf_with_glasspdf(path: &Path, hooks: &dyn PdfHooks) -> Result<ParsedDocument, String> {
    let document = crate::glass_pdf::open_file(path)?;
    let page_count = document.page_count();
    let mut text = String::new();
    let mut page_starts = Vec::new();
    let mut spans = Vec::new();
    let mut char_cursor = 0usize;
    let mut extracted_chars = 0usize;

    visit_pdf_text_layers(&document, hooks, |page_number, layer| {
        if !text.is_empty() {
            text.push_str("\n\n");
            char_cursor += 2;
        }
        page_starts.push(char_cursor);
        let marker = format!("[page {page_number}]\n");
        text.push_str(&marker);
        char_cursor += marker.chars().count();

        let page_start = char_cursor;
        for ch in layer.text.chars() {
            let normalized = if ch == '\r' { '\n' } else { ch };
            text.push(normalized);
            char_cursor += 1;
            if !normalized.is_whitespace() && !normalized.is_control() {
                extracted_chars += 1;
            }
        }
        spans.extend(layer.spans.into_iter().map(|located| ParsedTextSpan {
            text: located.span.text,
            page_number: Some(page_number as i64),
            start_char: page_start + located.start_char,
            end_char: page_start + located.end_char,
            bbox: Some(located.span.bbox),
        }));
    })?;

    if extracted_chars == 0 {
        return Err("PDFium found no text layer on any page".to_string());
    }

    let text = text.trim().to_string();
    let mut parsed = parsed_document_from_text(text, "pdfium", page_count, None);
    parsed.spans = spans;
    parsed.blocks = blocks_for_text(&parsed.text, &parsed.spans, None);
    parsed.chunks = chunks_for_text_in_pages(&parsed.text, &parsed.spans, &page_starts);
    Ok(parsed)
}

/// Hand each page's text layer to `visit`, in order. `hooks` are checked
/// before each page.
pub(super) fn visit_pdf_text_layers(
    document: &crate::glass_pdf::PdfDocument,
    hooks: &dyn PdfHooks,
    mut visit: impl FnMut(usize, crate::glass_pdf::PdfTextLayer),
) -> Result<(), String> {
    let page_count = document.page_count();
    for page_number in 1..=page_count {
        if hooks.is_cancelled() {
            return Err(format!(
                "cancelled before page {page_number} of {page_count}; nothing was returned"
            ));
        }
        visit(page_number, document.text_layer(page_number)?);
    }
    Ok(())
}

/// GlassWork's libpdfium locations, which `configure_pdfium` hands the
/// GlassPDF core at app setup.
fn pdfium_library_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("GLASSWORK_PDFIUM_LIB_DIR") {
        candidates.push(PathBuf::from(path));
    }
    if let Ok(path) = std::env::var("PDFIUM_DYNAMIC_LIB_PATH") {
        candidates.push(PathBuf::from(path));
    }

    let target = option_env!("GLASSWORK_TARGET_TRIPLE").unwrap_or("");
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    for root in pdfium_resource_roots() {
        if !target.is_empty() {
            candidates.push(root.join(target));
        }
        candidates.push(root.join(&platform));
        candidates.push(root);
    }

    candidates
}

fn pdfium_resource_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    // Tauri v2 bundles the `../../../resources/pdfium/**/*` glob under
    // `_up_/_up_/_up_/resources/pdfium` inside the platform resource dir.
    let bundled = |base: &Path| {
        base.join("_up_")
            .join("_up_")
            .join("_up_")
            .join("resources")
            .join("pdfium")
    };
    if let Some(resource_dir) = RESOURCE_DIR.get() {
        roots.push(bundled(resource_dir));
        roots.push(resource_dir.join("resources").join("pdfium"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            roots.push(parent.join("resources").join("pdfium"));
            roots.push(parent.join("pdfium"));
            // Windows resource dir is the exe dir; cover it even when the
            // resource dir was not recorded.
            roots.push(bundled(parent));
        }
    }
    // Dev builds: the vendored binaries live at the repo root.
    roots.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("resources")
            .join("pdfium"),
    );
    roots
}

pub(crate) fn parsed_document_from_text(
    text: String,
    backend: &str,
    pages: usize,
    ocr_confidence: Option<f32>,
) -> ParsedDocument {
    parsed_document_with_spans(text, backend, pages, ocr_confidence, Vec::new())
}

fn parsed_document_with_spans(
    text: String,
    backend: &str,
    pages: usize,
    ocr_confidence: Option<f32>,
    spans: Vec<ParsedTextSpan>,
) -> ParsedDocument {
    let chars = text.chars().count();
    let page_starts = spans.iter().map(|span| span.start_char).collect::<Vec<_>>();
    let blocks = blocks_for_text(&text, &spans, ocr_confidence);
    let chunks = chunks_for_text_in_pages(&text, &spans, &page_starts);
    ParsedDocument {
        text,
        blocks,
        chunks,
        spans,
        ocr_confidence,
        telemetry: ParsedDocumentTelemetry {
            backend: backend.to_string(),
            pages,
            chars,
            est_tokens: estimate_tokens(chars),
            fallback_reason: None,
        },
    }
}

#[cfg(test)]
fn chunks_for_text(text: &str, spans: &[ParsedTextSpan]) -> Vec<ParsedDocumentChunk> {
    chunks_for_text_in_pages(text, spans, &[])
}

/// Retain exact UTF-8 source slices and never overlap across known PDF pages.
/// Word windows remain bounded; source character offsets still address spans.
fn chunks_for_text_in_pages(
    text: &str,
    spans: &[ParsedTextSpan],
    page_starts: &[usize],
) -> Vec<ParsedDocumentChunk> {
    let words = words_with_ranges(text);
    if words.is_empty() {
        return Vec::new();
    }
    let mut boundaries = vec![0];
    boundaries.extend(
        page_starts
            .iter()
            .map(|start| words.partition_point(|word| word.start_char < *start)),
    );
    boundaries.push(words.len());
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut chunks = Vec::new();
    let step = CHUNK_TARGET_WORDS
        .saturating_sub(CHUNK_OVERLAP_WORDS)
        .max(1);
    for page in boundaries.windows(2) {
        let mut start = page[0];
        while start < page[1] {
            let end = (start + CHUNK_TARGET_WORDS).min(page[1]);
            let first = &words[start];
            let last = &words[end - 1];
            let content = &text[first.start_byte..last.end_byte];
            let (page_number, bbox) = range_anchor(content, spans, first.start_char, last.end_char);
            let mut anchor = anchor_json_for_range(page_number, bbox);
            anchor["startsMidLine"] = json!(text[..first.start_byte]
                .rsplit('\n')
                .next()
                .is_some_and(|line| !line.trim().is_empty()));
            anchor["endsMidLine"] = json!(text[last.end_byte..]
                .split('\n')
                .next()
                .is_some_and(|line| !line.trim().is_empty()));
            anchor["chunkLayoutVersion"] = json!(2);
            chunks.push(ParsedDocumentChunk {
                index: chunks.len() as i64,
                text: content.into(),
                page_number,
                start_char: first.start_char,
                end_char: last.end_char,
                bbox,
                anchor_json: anchor,
                heading_path: Vec::new(),
                confidence: None,
            });
            if end == page[1] {
                break;
            }
            start += step;
        }
    }
    chunks
}

fn blocks_for_text(
    text: &str,
    spans: &[ParsedTextSpan],
    confidence: Option<f32>,
) -> Vec<ParsedDocumentBlock> {
    let mut blocks = Vec::new();
    let mut cursor = 0usize;

    for segment in text.split("\n\n") {
        let segment_chars = segment.chars().count();
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            let leading_ws = segment.chars().take_while(|ch| ch.is_whitespace()).count();
            let trailing_ws = segment
                .chars()
                .rev()
                .take_while(|ch| ch.is_whitespace())
                .count();
            let start_char = cursor + leading_ws;
            let end_char = cursor + segment_chars.saturating_sub(trailing_ws);
            let (page_number, bbox) = range_anchor(trimmed, spans, start_char, end_char);
            blocks.push(ParsedDocumentBlock {
                block_index: blocks.len() as i64,
                kind: block_kind(trimmed),
                text: trimmed.to_string(),
                start_char,
                end_char,
                page_number,
                bbox,
                anchor_json: anchor_json_for_range(page_number, bbox),
                heading_path: Vec::new(),
                confidence,
            });
        }
        cursor += segment_chars + 2;
    }

    if blocks.is_empty() && !text.trim().is_empty() {
        let end_char = text.chars().count();
        let (page_number, bbox) = range_anchor(text, spans, 0, end_char);
        blocks.push(ParsedDocumentBlock {
            block_index: 0,
            kind: "paragraph".to_string(),
            text: text.trim().to_string(),
            start_char: 0,
            end_char,
            page_number,
            bbox,
            anchor_json: anchor_json_for_range(page_number, bbox),
            heading_path: Vec::new(),
            confidence,
        });
    }

    blocks
}

fn block_kind(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.starts_with("[page ") {
        "page".to_string()
    } else if lower.starts_with("[slide ") {
        "slide".to_string()
    } else if text.contains('\t') || text.matches('|').count() >= 2 {
        "table".to_string()
    } else if text
        .lines()
        .next()
        .is_some_and(|line| line.len() < 96 && !line.ends_with('.'))
    {
        "heading".to_string()
    } else {
        "paragraph".to_string()
    }
}

fn anchor_json_for_range(page_number: Option<i64>, bbox: Option<[f32; 4]>) -> serde_json::Value {
    match (page_number, bbox) {
        (Some(page), Some(bbox)) => json!({ "pageNumber": page, "bbox": bbox }),
        (Some(page), None) => json!({ "pageNumber": page }),
        (None, Some(bbox)) => json!({ "bbox": bbox }),
        (None, None) => json!({}),
    }
}

#[derive(Debug)]
struct ParsedWord {
    start_char: usize,
    end_char: usize,
    start_byte: usize,
    end_byte: usize,
}

fn words_with_ranges(text: &str) -> Vec<ParsedWord> {
    let mut words = Vec::new();
    let mut start = None;
    let mut count = 0;
    for (index, (byte, ch)) in text.char_indices().enumerate() {
        count = index + 1;
        if ch.is_whitespace() {
            if let Some((start_char, start_byte)) = start.take() {
                words.push(ParsedWord {
                    start_char,
                    start_byte,
                    end_char: index,
                    end_byte: byte,
                });
            }
        } else if start.is_none() {
            start = Some((index, byte));
        }
    }
    if let Some((start_char, start_byte)) = start {
        words.push(ParsedWord {
            start_char,
            start_byte,
            end_char: count,
            end_byte: text.len(),
        });
    }
    words
}

/// Where characters `start_char..end_char` cite. With positioned spans in
/// the range: the page of the first one, and the union of the range's spans
/// on that page, so a citation highlights only reader spans, on the page it
/// names (a range across a page break highlights its first page's part).
/// Without (fallback text, a page marker): the first `page N` in
/// `range_text`, and no box.
fn range_anchor(
    range_text: &str,
    spans: &[ParsedTextSpan],
    start_char: usize,
    end_char: usize,
) -> (Option<i64>, Option<[f32; 4]>) {
    let in_range = || {
        spans
            .iter()
            .filter(move |span| span.end_char > start_char && span.start_char < end_char)
    };
    let Some(page) = in_range().find_map(|span| span.page_number) else {
        return (first_page_number(range_text), None);
    };
    let bbox = in_range()
        .filter(|span| span.page_number == Some(page))
        .filter_map(|span| span.bbox)
        .reduce(|union, next| {
            [
                union[0].min(next[0]),
                union[1].min(next[1]),
                union[2].max(next[2]),
                union[3].max(next[3]),
            ]
        });
    (Some(page), bbox)
}

fn first_page_number(text: &str) -> Option<i64> {
    let lower = text.to_lowercase();
    let marker = "page";
    let marker_index = lower.find(marker)?;
    let after = &lower[marker_index + marker.len()..];
    let digits = after
        .chars()
        .skip_while(|ch| !ch.is_ascii_digit())
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>();
    digits.parse().ok()
}

fn estimate_tokens(chars: usize) -> usize {
    ((chars as f32) / 4.0).ceil() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_page_spans_own_long_chunks_even_with_page_like_body_text() {
        let first = format!("[page 1]\nUSD {}", "first ".repeat(310));
        let second = format!("[page 2]\nEUR [page 99] {}", "second ".repeat(310));
        let (text, spans) =
            crate::document_extract::combine_pdf_page_text([(1, first), (2, second)]);
        let parsed = parsed_document_with_spans(text.clone(), "synthetic-ocr", 2, None, spans);
        assert!(!parsed.has_text_layer());
        assert!(parsed.chunks.len() >= 4);
        for chunk in &parsed.chunks {
            assert!(matches!(chunk.page_number, Some(1 | 2)));
            assert!(chunk.bbox.is_none());
            assert_eq!(
                text.chars()
                    .skip(chunk.start_char)
                    .take(chunk.end_char - chunk.start_char)
                    .collect::<String>(),
                chunk.text
            );
            if chunk.text.contains("first") {
                assert_eq!(chunk.page_number, Some(1));
                assert!(!chunk.text.contains("second"));
            }
            if chunk.text.contains("second") {
                assert_eq!(chunk.page_number, Some(2));
                assert!(!chunk.text.contains("first"));
            }
        }
    }

    static ENV_LOCK: once_cell::sync::Lazy<tokio::sync::Mutex<()>> =
        once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));

    #[test]
    fn chunks_carry_bbox_for_overlapping_spans() {
        let text = "[page 1]\nAlpha beta".to_string();
        let spans = vec![
            ParsedTextSpan {
                text: "A".to_string(),
                page_number: Some(1),
                start_char: 9,
                end_char: 10,
                bbox: Some([10.0, 20.0, 15.0, 30.0]),
            },
            ParsedTextSpan {
                text: "b".to_string(),
                page_number: Some(1),
                start_char: 15,
                end_char: 16,
                bbox: Some([40.0, 22.0, 44.0, 31.0]),
            },
        ];

        let chunks = chunks_for_text(&text, &spans);

        assert_eq!(chunks[0].page_number, Some(1));
        assert_eq!(chunks[0].bbox, Some([10.0, 20.0, 44.0, 31.0]));
    }

    #[test]
    fn detects_text_layer_when_spans_have_bboxes() {
        let mut parsed = parsed_document_from_text("Example".to_string(), "pdfium", 1, None);
        assert!(!parsed.has_text_layer());
        parsed.spans.push(ParsedTextSpan {
            text: "E".to_string(),
            page_number: Some(1),
            start_char: 0,
            end_char: 1,
            bbox: Some([1.0, 2.0, 3.0, 4.0]),
        });
        assert!(parsed.has_text_layer());
    }

    #[test]
    fn parsed_text_creates_blocks_and_chunk_ranges() {
        let parsed = parsed_document_from_text(
            "Overview\n\n[page 2]\nThe policy requires written approval before renewal."
                .to_string(),
            "fallback",
            2,
            Some(0.9),
        );

        assert_eq!(parsed.blocks.len(), 2);
        assert_eq!(parsed.blocks[0].kind, "heading");
        assert_eq!(parsed.blocks[1].page_number, Some(2));
        assert!(parsed.chunks[0].start_char < parsed.chunks[0].end_char);
        assert_eq!(
            parsed.chunks[0]
                .anchor_json
                .get("pageNumber")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
    }

    /// Whether the GlassPDF core can bind PDFium here; `false` prints why.
    fn glasspdf_available(path: &Path) -> bool {
        match crate::glass_pdf::PdfDocument::open(std::fs::read(path).unwrap()) {
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping GlassPDF extraction: {error}");
                false
            }
            _ => true,
        }
    }

    #[tokio::test]
    async fn pdfium_fixture_extracts_text_layer_and_bboxes_when_available() {
        let _guard = ENV_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("fixture.pdf");
        crate::document_extract::create_text_pdf(&pdf_path, "Fixture", "GlassWork PDF fixture")
            .unwrap();
        if !glasspdf_available(&pdf_path) {
            return;
        }

        let parsed =
            parse_pdf_document_sync(&pdf_path, &crate::glass_pdf::hooks_for(None)).unwrap();

        assert_eq!(parsed.telemetry.backend, "pdfium");
        assert_eq!(parsed.telemetry.fallback_reason, None);
        assert!(parsed.text.contains("GlassWork PDF fixture"));
        assert!(parsed.has_text_layer());
        assert!(parsed.spans.iter().any(|span| span.bbox.is_some()));
        assert!(parsed.chunks.iter().any(|chunk| chunk.bbox.is_some()));
    }

    /// A one-page PDF whose only content is `jpeg` (a DCTDecode image)
    /// drawn over the whole `width` x `height` point page: no text layer.
    #[cfg(target_os = "macos")]
    fn image_only_pdf(jpeg: &[u8], pixels: (u32, u32), width: u32, height: u32) -> Vec<u8> {
        let content = format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q");
        let (pixel_width, pixel_height) = pixels;
        let objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] \
                 /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>"
            )
            .into_bytes(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            )
            .into_bytes(),
            [
                format!(
                    "<< /Type /XObject /Subtype /Image /Width {pixel_width} \
                     /Height {pixel_height} /ColorSpace /DeviceRGB /BitsPerComponent 8 \
                     /Filter /DCTDecode /Length {} >>\nstream\n",
                    jpeg.len()
                )
                .as_bytes(),
                jpeg,
                b"\nendstream",
            ]
            .concat(),
        ];
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            bytes.extend_from_slice(body);
            bytes.extend_from_slice(b"\nendobj\n");
        }
        let xref = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
        );
        for offset in &offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );
        bytes
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn image_only_pdf_uses_packaged_ocr() {
        let _guard = ENV_LOCK.lock().await;
        let dir = tempfile::tempdir().expect("temp directory");
        let pdf_path = dir.path().join("scanned-agreement.pdf");
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="300" viewBox="0 0 1200 300">
          <rect width="1200" height="300" fill="#ffffff"/>
          <text x="60" y="130" font-family="JetBrains Mono" font-size="64" fill="#000000">SPORTS CLUBS AGREEMENT</text>
          <text x="60" y="220" font-family="JetBrains Mono" font-size="52" fill="#000000">Racquet Brands LLC</text>
        </svg>"##;
        let raster = crate::spreadsheet::render::raster::rasterize(svg, 1.0)
            .expect("rasterize scanned agreement");
        let image = image::load_from_memory(&raster.png)
            .expect("load agreement image")
            .into_rgb8();
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&image)
            .expect("encode agreement image");
        let pixels = (image.width(), image.height());
        std::fs::write(&pdf_path, image_only_pdf(&jpeg, pixels, 720, 180)).expect("save PDF");
        if !glasspdf_available(&pdf_path) {
            return;
        }

        let parsed = parse_pdf_document_sync(&pdf_path, &crate::glass_pdf::hooks_for(None))
            .expect("OCR image-only PDF");

        assert_eq!(parsed.telemetry.backend, "macos_vision");
        assert_eq!(parsed.telemetry.pages, 1);
        assert_eq!(
            parsed.telemetry.fallback_reason.as_deref(),
            Some("PDFium found no text layer on any page")
        );
        assert!(parsed.text.contains("SPORTS CLUBS AGREEMENT"));
        assert!(parsed.text.contains("Racquet Brands"));
        assert!(parsed.ocr_confidence.is_some());
        assert!(!parsed.has_text_layer());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "isolated native OCR/index metadata fixtures; owns global database"]
    async fn scanned_pdf_metadata_scope_matrix() {
        use crate::storage::{db, gr};
        use sha2::{Digest, Sha256};
        let root = tempfile::Builder::new()
            .prefix("glasswork-scanned-metadata-")
            .tempdir()
            .unwrap()
            .keep();
        db::init_with_connection(rusqlite::Connection::open(root.join("database.sqlite")).unwrap())
            .unwrap();
        if let Ok(pointer) = std::env::var("GLASSWORK_SCANNED_METADATA_ROOT") {
            std::fs::write(pointer, root.to_string_lossy().as_bytes()).unwrap();
        }
        let mut records = Vec::new();
        for repeat in 1..=3 {
            for (case, header, expected) in [
                ("written-month", "Published 31 March 2026", "declared"),
                ("ambiguous-numeric", "Published 03/04/2026", "ambiguous"),
                ("absent-date", "Quarterly financial report", "unknown"),
            ] {
                let path = root.join(format!("{case}-{repeat}.pdf"));
                let lines = [
                    header,
                    "Reporting period: FY2025",
                    "Units: USD millions",
                    "Revenue is 12.",
                ];
                let text=lines.iter().enumerate().map(|(i,line)|format!(r##"<text x="60" y="{}" font-family="JetBrains Mono" font-size="48" fill="#000000">{line}</text>"##,90+i*85)).collect::<String>();
                let svg = format!(
                    r##"<svg xmlns="http://www.w3.org/2000/svg" width="1500" height="420"><rect width="1500" height="420" fill="#ffffff"/>{text}</svg>"##
                );
                let raster = crate::spreadsheet::render::raster::rasterize(&svg, 1.0).unwrap();
                let image = image::load_from_memory(&raster.png).unwrap().into_rgb8();
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
                    .encode_image(&image)
                    .unwrap();
                let bytes = image_only_pdf(&jpeg, (image.width(), image.height()), 750, 210);
                std::fs::write(&path, &bytes).unwrap();
                let parsed =
                    parse_pdf_document_sync(&path, &crate::glass_pdf::hooks_for(None)).unwrap();
                let project = format!("scan-{}", uuid::Uuid::new_v4());
                db::with_db(|conn| {let now=chrono::Utc::now().to_rfc3339();conn.execute("INSERT INTO projects(id,name,working_directory,created_at,last_activity_at) VALUES (?,'Scanned fixture',?,?,?)",rusqlite::params![project,root.to_string_lossy(),now,now])?;Ok(())}).unwrap();
                let (source, _) =
                    crate::commands::gr_project_documents::index_local_document(&project, &path)
                        .await
                        .unwrap();
                let analysis = gr::analyze_source_ids(
                    &project,
                    "Revenue FY2025",
                    "ask",
                    std::slice::from_ref(&source.id),
                )
                .unwrap();
                let citation = analysis
                    .citations
                    .iter()
                    .find(|c| c.passage_text.as_deref().unwrap_or("").contains("Revenue"));
                let status = citation
                    .and_then(|c| c.passage_metadata.source_header.as_ref())
                    .map(|h| serde_json::to_value(&h.publication_date.status).unwrap())
                    .unwrap_or(json!("unknown"));
                let checks = json!({"ocr_backend":parsed.telemetry.backend=="macos_vision","ocr_disclosed":parsed.telemetry.fallback_reason.as_deref()==Some("PDFium found no text layer on any page"),"no_text_layer":!parsed.has_text_layer(),"source_unchanged":std::fs::read(&path).unwrap()==bytes,"revenue_retrieved":citation.is_some(),"publication_qualified":status==expected,"no_invented_columns":analysis.citations.iter().all(|c|c.passage_metadata.table_columns.is_empty())});
                let passed = checks
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|v| v == &json!(true));
                records.push(json!({"case":case,"repeat":repeat,"source_id":source.id,"path":path,"source_sha256":format!("{:x}",Sha256::digest(&bytes)),"expected_publication":expected,"observed_publication":status,"checks":checks,"passed":passed,"parsed":parsed,"analysis":analysis}));
                std::fs::write(
                    root.join("results.json"),
                    serde_json::to_vec_pretty(&records).unwrap(),
                )
                .unwrap();
            }
        }
        println!("SCANNED_METADATA_EVIDENCE {}", root.display());
        assert!(
            records.iter().all(|r| r["passed"] == true),
            "scanned metadata failures: {}",
            serde_json::to_string(
                &records
                    .iter()
                    .map(|r| json!({"case":r["case"],"repeat":r["repeat"],"checks":r["checks"]}))
                    .collect::<Vec<_>>()
            )
            .unwrap()
        );
    }

    /// Bytes the core refuses (or cannot read at all, with no PDFium) go to
    /// the installed fallback, and the result says why the core did not
    /// serve them.
    #[cfg(unix)]
    #[tokio::test]
    async fn falls_back_when_glasspdf_cannot_read_the_file() {
        let _guard = ENV_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("fixture.pdf");
        std::fs::write(&pdf_path, b"%PDF-1.4\n% fixture\n").unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let pdftotext = bin_dir.join("pdftotext");
        // PATH is process-wide, so a test running beside this one that
        // reaches the fallback finds this fake too. It reads only this
        // fixture and fails otherwise, like an installed pdftotext that
        // cannot read the file.
        std::fs::write(
            &pdftotext,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo pdftotext; exit 0; fi\n\
                 if [ \"$2\" = '{}' ]; then echo 'Fallback text from pdftotext'; exit 0; fi\n\
                 exit 1\n",
                pdf_path.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&pdftotext).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&pdftotext, perms).unwrap();

        let previous_path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{previous_path}", bin_dir.display()));

        let parsed = parse_pdf_document_sync(&pdf_path, &crate::glass_pdf::hooks_for(None));

        std::env::set_var("PATH", previous_path);
        let parsed = parsed.unwrap();
        assert_eq!(parsed.telemetry.backend, "pdftotext");
        assert!(parsed.text.contains("Fallback text from pdftotext"));
        let reason = parsed
            .telemetry
            .fallback_reason
            .clone()
            .expect("the fallback is disclosed");
        assert!(!reason.is_empty());
        let telemetry = serde_json::to_value(&parsed.telemetry).unwrap();
        assert_eq!(telemetry["fallbackReason"], reason.as_str());
        // Grounded Research stores the reason with the source too.
        assert_eq!(
            parsed.extraction_quality()["fallbackReason"],
            reason.as_str()
        );
    }
}
