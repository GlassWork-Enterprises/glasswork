pub(crate) mod financial_table_facts;
pub(crate) mod html_tables;
mod native_ocr;
mod parse;
mod pdf_writer;
mod search_text;

pub(crate) use parse::{
    configure_pdfium, parse_local_document, parse_pdf_document_sync, parsed_document_from_text,
    ParsedDocument, ParsedDocumentBlock, ParsedDocumentChunk,
};
pub(crate) use pdf_writer::create_text_pdf;
#[cfg(test)]
pub(crate) use search_text::is_cached_for_search;
pub(crate) use search_text::{searchable_text, SearchTextError, SearchableFormat, SearchableText};

use std::io::Read;
use std::path::{Path, PathBuf};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
};

use crate::background_process::std_background as Command;

use calamine::{Data, Reader};

/// Whether an error MESSAGE means the PDFium binding itself is unavailable,
/// as opposed to PDFium rejecting a particular document.
///
/// Test-only. Production code branches on a GlassPDF error's kind
/// (`PdfErrorKind::BackendUnavailable`), never on its prose; the forms byte
/// scan did, and a predicate as broad as `contains("pdfium")` relabelled an
/// encrypted file as "pdfium unavailable". Tests that hold a `PdfError`
/// check its kind too. This remains for tests that see only text: a tool's
/// result.
#[cfg(test)]
pub(crate) fn pdfium_unavailable(error: &str) -> bool {
    crate::glass_pdf::backend_unavailable(error)
}

/// Whether an OCR error means this platform has no OCR backend at all: no
/// packaged native engine (`native_ocr::extract_image_text` off macOS) and
/// no Tesseract fallback (`extract_image_ocr_with_backend`). Tests may
/// excuse only that; any other OCR error is a failure of the code under test.
#[cfg(test)]
pub(crate) fn ocr_backend_unavailable(error: &str) -> bool {
    error.contains("No packaged native OCR backend") && error.contains("Tesseract is not available")
}

pub(crate) fn infer_source_type(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".pdf") {
        "pdf"
    } else if lower.contains("text/csv")
        || lower.ends_with(".csv")
        || lower.ends_with(".tsv")
        || lower.ends_with(".xlsx")
        || lower.ends_with(".xlsm")
        || lower.ends_with(".xls")
        || lower.ends_with(".xlsb")
        || lower.ends_with(".ods")
    {
        "sheet"
    } else if lower.contains("image/")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
    {
        "image"
    } else if is_audio_path(&lower) {
        "audio"
    } else if lower.contains("text/html") || lower.ends_with(".html") || lower.ends_with(".htm") {
        "web"
    } else {
        "doc"
    }
}

pub(crate) fn is_audio_path(lower: &str) -> bool {
    lower.contains("audio/")
        || lower.ends_with(".mp3")
        || lower.ends_with(".m4a")
        || lower.ends_with(".wav")
        || lower.ends_with(".ogg")
        || lower.ends_with(".flac")
        || lower.ends_with(".webm")
        || lower.ends_with(".aac")
        || lower.ends_with(".amr")
}

pub(crate) async fn extract_audio_transcript(_path: &str) -> Result<String, String> {
    Err("Audio sources are not supported in this build of GlassWork.".to_string())
}

pub(crate) async fn extract_local_document(path: &str) -> Result<String, String> {
    parse::parse_local_document(path)
        .await
        .map(|parsed| parsed.text)
}

pub(crate) struct PdfTextFallback {
    pub(crate) text: String,
    pub(crate) backend: &'static str,
    pub(crate) pages: Option<usize>,
    pub(crate) ocr_confidence: Option<f32>,
    pub(crate) page_spans: Vec<parse::ParsedTextSpan>,
}

struct ImageOcrExtraction {
    text: String,
    backend: &'static str,
    confidence: Option<f32>,
}

pub(crate) async fn extract_local_document_fallback(path: &str) -> Result<String, String> {
    let lower = path.to_lowercase();
    if lower.ends_with(".pdf") {
        return extract_pdf_text_fallback(path);
    }
    if lower.ends_with(".docx") {
        return extract_docx_text(path);
    }
    if lower.ends_with(".pptx") {
        return extract_pptx_text(path);
    }
    if is_spreadsheet_path(&lower) {
        return extract_spreadsheet_text(path);
    }
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".tiff")
        || lower.ends_with(".tif")
        || lower.ends_with(".webp")
    {
        return extract_image_ocr(path);
    }
    if is_audio_path(&lower) {
        return extract_audio_transcript(path).await;
    }
    ensure_source_file_fits(path)?;
    tokio::fs::read_to_string(path).await.map_err(|e| {
        format!(
            "Could not read local source as text: {}",
            crate::utils::describe_read_error(&e)
        )
    })
}

pub(crate) fn extract_pdf_text_fallback(path: &str) -> Result<String, String> {
    extract_pdf_text_fallback_with_backend(path).map(|extraction| extraction.text)
}

pub(crate) fn extract_pdf_text_fallback_with_backend(
    path: &str,
) -> Result<PdfTextFallback, String> {
    let mut failures = Vec::new();
    if command_exists("pdftotext") {
        match Command::new("pdftotext")
            .args(["-layout", path, "-"])
            .output()
        {
            Ok(output) if output.status.success() => {
                let (text, page_spans) =
                    normalized_pdf_page_text(&String::from_utf8_lossy(&output.stdout));
                if !text.is_empty() {
                    let pages = page_spans
                        .iter()
                        .filter_map(|span| span.page_number)
                        .max()
                        .map(|page| page as usize);
                    return Ok(PdfTextFallback {
                        text,
                        backend: "pdftotext",
                        pages,
                        ocr_confidence: None,
                        page_spans,
                    });
                }
                failures.push("pdftotext found no readable text layer".to_string());
            }
            Ok(_) => failures.push("pdftotext could not extract this PDF".to_string()),
            Err(error) => failures.push(format!("Could not run pdftotext: {error}")),
        }
    }

    match extract_pdf_ocr_with_backend(path, ocr_max_pages()) {
        Ok(extraction) => return Ok(extraction),
        Err(error) => failures.push(error),
    }

    if failures.is_empty() {
        failures.push("no PDF text or OCR backend was available".to_string());
    }
    Err(format!(
        "Could not extract PDF text. {}",
        failures.join("; ")
    ))
}

/// OCR a PDF through the same packaged-first backend used by source
/// ingestion and `document_read`. External Poppler/Tesseract remains a
/// fallback for platforms without a native OCR backend.
pub(crate) fn extract_pdf_ocr_with_backend(
    path: &str,
    max_pages: Option<usize>,
) -> Result<PdfTextFallback, String> {
    let mut failures = Vec::new();
    match extract_pdf_ocr_with_pdfium(path, max_pages) {
        Ok(extraction) => return Ok(extraction),
        Err(error) => failures.push(error),
    }

    if command_exists("tesseract") && command_exists("pdftoppm") {
        match extract_pdf_ocr_with_poppler(path, max_pages) {
            Ok(page_text) => {
                let (text, page_spans) = combine_pdf_page_text(page_text);
                return Ok(PdfTextFallback {
                    pages: page_spans
                        .iter()
                        .filter_map(|span| span.page_number)
                        .max()
                        .map(|page| page as usize),
                    text,
                    backend: "tesseract",
                    ocr_confidence: None,
                    page_spans,
                });
            }
            Err(error) => failures.push(error),
        }
    }

    Err(format!("Could not OCR PDF. {}", failures.join("; ")))
}

fn extract_pdf_ocr_with_pdfium(
    path: &str,
    max_pages: Option<usize>,
) -> Result<PdfTextFallback, String> {
    let temp_root =
        std::env::temp_dir().join(format!("glasswork_pdfium_ocr_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_root)
        .map_err(|error| format!("Could not create OCR temp directory: {error}"))?;
    let result = (|| {
        let page_images = parse::render_pdf_pages_to_png(
            Path::new(path),
            &temp_root,
            max_pages.filter(|value| *value > 0),
        )
        .map_err(|error| format!("Could not render PDF pages for OCR: {error}"))?;
        if page_images.is_empty() {
            return Err("PDF contained no pages to OCR.".to_string());
        }

        let mut text_parts = Vec::new();
        let mut backend = None;
        let mut confidences = Vec::new();
        for page in &page_images {
            let extraction = extract_image_ocr_with_backend(&page.path, Some(page.page_number))
                .map_err(|error| format!("Could not OCR PDF page {}: {error}", page.page_number))?;
            backend = match backend {
                None => Some(extraction.backend),
                Some(current) if current == extraction.backend => Some(current),
                Some(_) => Some("mixed_ocr"),
            };
            if let Some(confidence) = extraction.confidence {
                confidences.push(confidence);
            }
            if !extraction.text.trim().is_empty() {
                text_parts.push((page.page_number, extraction.text));
            }
        }

        let (text, page_spans) = combine_pdf_page_text(text_parts);
        if text.is_empty() {
            return Err("OCR ran, but no text was found in the PDF pages.".to_string());
        }
        let confidence = (!confidences.is_empty())
            .then(|| confidences.iter().sum::<f32>() / confidences.len() as f32);
        Ok(PdfTextFallback {
            text,
            backend: backend.unwrap_or("ocr"),
            pages: Some(page_images.len()),
            ocr_confidence: confidence,
            page_spans,
        })
    })();
    let _ = std::fs::remove_dir_all(&temp_root);
    result
}

fn extract_pdf_ocr_with_poppler(
    path: &str,
    max_pages: Option<usize>,
) -> Result<Vec<(usize, String)>, String> {
    let temp_root =
        std::env::temp_dir().join(format!("glasswork_pdf_ocr_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_root)
        .map_err(|e| format!("Could not create OCR temp directory: {e}"))?;
    let prefix = temp_root.join("page");
    let prefix_text = prefix.to_string_lossy().to_string();
    let mut args = vec!["-png".to_string(), "-f".to_string(), "1".to_string()];
    if let Some(max_pages) = max_pages.filter(|value| *value > 0) {
        args.push("-l".to_string());
        args.push(max_pages.to_string());
    }
    args.push(path.to_string());
    args.push(prefix_text);

    let output = Command::new("pdftoppm")
        .args(&args)
        .output()
        .map_err(|e| format!("Could not run pdftoppm: {e}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&temp_root);
        return Err("Could not rasterize PDF pages for OCR.".to_string());
    }

    let mut text_parts = Vec::new();
    let entries = std::fs::read_dir(&temp_root)
        .map_err(|e| format!("Could not read OCR temp directory: {e}"))?;
    let mut page_paths = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("png"))
        .collect::<Vec<_>>();
    page_paths.sort_by_key(|path| page_number_from_image_path(path));

    for page_path in page_paths {
        if page_path.extension().and_then(|value| value.to_str()) != Some("png") {
            continue;
        }
        let page_number = page_number_from_image_path(&page_path);
        if let Ok(text) = extract_image_ocr_layout(
            &page_path.to_string_lossy(),
            (page_number != usize::MAX).then_some(page_number),
        ) {
            if page_number != usize::MAX {
                text_parts.push((page_number, text));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&temp_root);
    if text_parts.is_empty() {
        Err("OCR ran, but no text was found in the PDF pages.".to_string())
    } else {
        Ok(text_parts)
    }
}

fn ocr_max_pages() -> Option<usize> {
    // New name first; the old KNOWLEDGE_* name stays as a fallback so
    // existing environments keep working.
    std::env::var("GLASSWORK_OCR_MAX_PAGES")
        .or_else(|_| std::env::var("KNOWLEDGE_OCR_MAX_PAGES"))
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
}

fn ocr_language() -> String {
    std::env::var("GLASSWORK_OCR_LANG")
        .or_else(|_| std::env::var("KNOWLEDGE_OCR_LANG"))
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "eng".to_string())
}

fn page_number_from_image_path(path: &Path) -> usize {
    path.file_stem()
        .and_then(|value| value.to_str())
        .and_then(|value| value.rsplit('-').next())
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(usize::MAX)
}

fn extract_docx_text(path: &str) -> Result<String, String> {
    extract_docx_document(path).map(|extraction| extraction.text)
}

struct DocxTextExtraction {
    text: String,
    backend: &'static str,
    // If extraction cannot retain every native table's scope, do not
    // reconstruct column metadata from coincidental Markdown in a cell.
    table_scope_unknown: bool,
}

const DOCX_TEXT_BOX_BOUNDARY: &str = "[DOCX scope boundary: text box]";

/// Recognize retained DOCX scope delimiters emitted by native extraction.
/// A document-wide header scan must stop here; passage-local quotations
/// and their declared metadata remain available to retrieval.
pub(crate) fn is_docx_scope_boundary(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("[DOCX ") && line.ends_with(']')
}

fn extract_docx_document(path: &str) -> Result<DocxTextExtraction, String> {
    ensure_source_file_fits(path)?;
    let bytes = std::fs::read(path).map_err(|error| {
        format!(
            "Could not read DOCX: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let document = match crate::glass_docx::DocxDocument::open(bytes) {
        Ok(document)
            if !document.descriptor().tables.is_empty()
                && document.descriptor().images.is_empty() =>
        {
            document
        }
        _ => return extract_docx_xml_text(path),
    };
    let descriptor = document.descriptor();
    let mut ownership = HashMap::new();
    for table in &descriptor.tables {
        for ordinal in &table.paragraph_ordinals {
            *ownership
                .entry((table.part.as_str(), *ordinal))
                .or_insert(0usize) += 1;
        }
    }
    let tables_by_paragraph = descriptor
        .tables
        .iter()
        .flat_map(|table| {
            table
                .paragraph_ordinals
                .iter()
                .map(move |ordinal| ((table.part.as_str(), *ordinal), table))
        })
        .collect::<HashMap<_, _>>();
    let rectangular = descriptor
        .tables
        .iter()
        .map(|table| {
            let valid = table.header_rows == 1
                && table.rows.len() > 1
                && table
                    .paragraph_ordinals
                    .iter()
                    .all(|ordinal| ownership.get(&(table.part.as_str(), *ordinal)) == Some(&1))
                && table.rows.iter().all(|row| {
                    row.cells.len() == table.rows[0].cells.len()
                        && row.cells.iter().all(|cell| {
                            cell.column_span == 1
                                && cell.vertical_merge.is_none()
                                && !cell.text.contains(['|', '\n', '\r'])
                        })
                });
            ((table.part.as_str(), table.ordinal), valid)
        })
        .collect::<HashMap<_, _>>();

    let mut result = Vec::new();
    let mut emitted = HashSet::new();
    let mut part = None;
    for paragraph in &descriptor.paragraphs {
        if paragraph.is_alternate_fallback() {
            continue;
        }
        if part.is_some_and(|previous: &str| previous != paragraph.anchor.part) {
            result.push(format!("[DOCX part {}]", paragraph.anchor.part));
        }
        part = Some(paragraph.anchor.part.as_str());
        if paragraph.explicit_page_breaks > 0 || paragraph.layout.page_break_before == Some(true) {
            result.push("[DOCX page boundary]".into());
        }
        let table = tables_by_paragraph.get(&(paragraph.anchor.part.as_str(), paragraph.ordinal));
        if let Some(table) = table {
            let rectangular = rectangular.get(&(table.part.as_str(), table.ordinal)) == Some(&true);
            if rectangular {
                if emitted.insert((table.part.as_str(), table.ordinal)) {
                    for (index, row) in table.rows.iter().enumerate() {
                        result.push(format!(
                            "| {} |",
                            row.cells
                                .iter()
                                .map(|cell| cell.text.as_str())
                                .collect::<Vec<_>>()
                                .join(" | ")
                        ));
                        if index == 0 {
                            result
                                .push(format!("| {} |", vec!["---"; row.cells.len()].join(" | ")));
                        }
                    }
                }
                continue;
            }
            if emitted.insert((table.part.as_str(), table.ordinal)) {
                result.push(
                    "[DOCX table scope unknown: merged, multiline, or unmarked headers]".into(),
                );
            }
        }
        if !paragraph.text.trim().is_empty() {
            if paragraph.parent_paragraph_id.is_some() {
                result.push(DOCX_TEXT_BOX_BOUNDARY.into());
            }
            result.push(paragraph.text.clone());
            if paragraph.parent_paragraph_id.is_some() {
                result.push(DOCX_TEXT_BOX_BOUNDARY.into());
            }
        }
    }
    if result.is_empty() {
        Err("DOCX did not contain readable text.".into())
    } else {
        Ok(DocxTextExtraction {
            text: result.join("\n"),
            backend: "glassdocx",
            table_scope_unknown: rectangular.values().any(|valid| !valid),
        })
    }
}

/// The XML of every DOCX part that holds text: the body, headers,
/// footers, notes and comments. `stopped` is checked before each part.
fn docx_xml_parts(path: &str, stopped: &dyn Fn() -> bool) -> Result<Vec<(String, String)>, String> {
    let file = std::fs::File::open(path).map_err(|error| {
        format!(
            "Could not open DOCX: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("Could not read DOCX archive: {error}"))?;
    let names = office_part_names(&mut archive, |name| {
        name == "word/document.xml"
            || name.starts_with("word/header")
            || name.starts_with("word/footer")
            || name.starts_with("word/footnotes")
            || name.starts_with("word/endnotes")
            || name.starts_with("word/comments")
    });
    let mut parts = Vec::new();
    for name in names {
        if stopped() {
            return Err("DOCX extraction stopped.".into());
        }
        let xml = read_office_part(&mut archive, &name, "DOCX")?;
        parts.push((name, xml));
    }
    Ok(parts)
}

/// Existing permissive text path remains for non-table/unsupported packages and
/// images. Do not invent table structure after XML text has lost its cell grid.
fn extract_docx_xml_text(path: &str) -> Result<DocxTextExtraction, String> {
    let mut parts = Vec::new();
    let text_boxes =
        regex::Regex::new(r"<w:txbxContent\b[^>]*>").map_err(|error| error.to_string())?;
    let tables = regex::Regex::new(r"<w:tbl(?:\s[^>]*)?>").map_err(|error| error.to_string())?;
    let mut table_scope_unknown = false;
    for (name, xml) in docx_xml_parts(path, &|| false)? {
        // Text boxes and non-body parts are quoted local scopes, not
        // document header declarations. Keep boundaries in the retained
        // extraction so metadata consumers cannot promote their labels.
        if tables.is_match(&xml) {
            table_scope_unknown = true;
        }
        let xml = tables.replace_all(
            &xml,
            "\n[DOCX table scope unknown: XML fallback did not retain the native grid]\n$0",
        );
        let scoped = text_boxes.replace_all(&xml, format!("\n{DOCX_TEXT_BOX_BOUNDARY}\n$0"));
        let scoped = scoped.replace(
            "</w:txbxContent>",
            &format!("\n{DOCX_TEXT_BOX_BOUNDARY}\n</w:txbxContent>"),
        );
        let text = office_xml_to_text(&scoped);
        if !text.is_empty() {
            if name == "word/document.xml" {
                parts.push(text);
            } else {
                parts.push(format!("[DOCX part {name}]\n{text}"));
            }
        }
    }
    if parts.is_empty() {
        Err("DOCX did not contain readable text XML.".into())
    } else {
        Ok(DocxTextExtraction {
            text: parts.join("\n\n"),
            backend: "office_xml",
            table_scope_unknown,
        })
    }
}

fn extract_pptx_text(path: &str) -> Result<String, String> {
    let slides: Vec<String> = read_pptx_slides(path, &|| false)?
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(number, text)| format!("[slide {number}]\n{text}"))
        .collect();
    if slides.is_empty() {
        Err("PPTX slides did not contain readable text.".to_string())
    } else {
        Ok(slides.join("\n\n"))
    }
}

/// Each slide's number in the deck and its text. `stopped` is checked before
/// each slide.
fn read_pptx_slides(
    path: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<(usize, String)>, String> {
    let file = std::fs::File::open(path).map_err(|e| {
        format!(
            "Could not open PPTX: {}",
            crate::utils::describe_read_error(&e)
        )
    })?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Could not read PPTX archive: {e}"))?;
    let slide_names = office_part_names(&mut archive, |name| {
        name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
    });
    if slide_names.is_empty() {
        return Err("PPTX did not contain slide XML.".to_string());
    }
    // A part's file name keeps the number the slide was created with, so a
    // reordered deck needs the presentation's own order. Without one, the
    // file names are the only order there is.
    let slides = pptx_slide_order(&mut archive, &slide_names).unwrap_or_else(|| {
        slide_names
            .into_iter()
            .enumerate()
            .map(|(index, name)| (slide_number_from_path(&name).unwrap_or(index + 1), name))
            .collect()
    });
    slides
        .into_iter()
        .map(|(number, name)| {
            if stopped() {
                return Err("PPTX extraction stopped.".to_string());
            }
            let xml = read_office_part(&mut archive, &name, "PPTX")?;
            Ok((number, office_xml_to_text(&xml)))
        })
        .collect()
}

/// Slide parts by position in the deck, from the presentation's slide list
/// and its relationships. `None` when either is missing or names no slide.
fn pptx_slide_order<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    slide_names: &[String],
) -> Option<Vec<(usize, String)>> {
    let presentation = read_office_part(archive, "ppt/presentation.xml", "PPTX").ok()?;
    let relationships =
        read_office_part(archive, "ppt/_rels/presentation.xml.rels", "PPTX").ok()?;
    let relationship = regex::Regex::new(r"<Relationship\s[^>]*>").ok()?;
    let id = regex::Regex::new(r#"\sId="([^"]+)""#).ok()?;
    let target = regex::Regex::new(r#"\sTarget="([^"]+)""#).ok()?;
    let slide_id = regex::Regex::new(r#"<p:sldId\s[^>]*\br:id="([^"]+)""#).ok()?;
    let targets: HashMap<&str, String> = relationship
        .find_iter(&relationships)
        .filter_map(|tag| {
            let target = target.captures(tag.as_str())?.get(1)?.as_str();
            let part = match target.strip_prefix('/') {
                Some(absolute) => absolute.to_string(),
                None => format!("ppt/{target}"),
            };
            Some((id.captures(tag.as_str())?.get(1)?.as_str(), part))
        })
        .collect();
    let slides: Vec<(usize, String)> = slide_id
        .captures_iter(&presentation)
        .enumerate()
        .filter_map(|(index, slide)| {
            let part = targets.get(slide.get(1)?.as_str())?;
            slide_names
                .contains(part)
                .then(|| (index + 1, part.clone()))
        })
        .collect();
    (!slides.is_empty()).then_some(slides)
}

/// The most one XML part of an Office file may expand to, and the most a
/// whole source file or fetched page may hold. A zip part declares its own
/// size and can lie, so the part is read through a counting limit: a small
/// archive built to expand without end is refused, not read into memory.
const MAX_OFFICE_PART_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_URL_BODY_BYTES: usize = 32 * 1024 * 1024;

fn read_office_part<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
    format: &str,
) -> Result<String, String> {
    let part = archive
        .by_name(name)
        .map_err(|error| format!("Could not open {format} part {name}: {error}"))?;
    let mut xml = String::new();
    part.take(MAX_OFFICE_PART_BYTES + 1)
        .read_to_string(&mut xml)
        .map_err(|error| format!("Could not read {format} part {name}: {error}"))?;
    if xml.len() as u64 > MAX_OFFICE_PART_BYTES {
        return Err(format!(
            "{format} part {name} expands past {} MB; the file was not indexed.",
            MAX_OFFICE_PART_BYTES / (1024 * 1024)
        ));
    }
    Ok(xml)
}

/// Refuse a source file too large to hold in memory, before reading it.
fn ensure_source_file_fits(path: &str) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_SOURCE_FILE_BYTES => Err(format!(
            "This file is {} MB; sources up to {} MB can be indexed.",
            metadata.len() / (1024 * 1024),
            MAX_SOURCE_FILE_BYTES / (1024 * 1024)
        )),
        // A missing or unreadable file fails at the read, with its own message.
        _ => Ok(()),
    }
}

fn office_part_names<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    include: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut names = (0..archive.len())
        .filter_map(|index| {
            let file = archive.by_index(index).ok()?;
            let name = file.name().ok()?.into_owned();
            Some(name)
        })
        .filter(|name| include(name))
        .collect::<Vec<_>>();
    names.sort_by_key(|name| {
        (
            slide_number_from_path(name).unwrap_or(usize::MAX),
            name.clone(),
        )
    });
    names
}

fn slide_number_from_path(name: &str) -> Option<usize> {
    let stem = Path::new(name).file_stem()?.to_str()?;
    stem.strip_prefix("slide")?.parse().ok()
}

fn is_spreadsheet_path(lower: &str) -> bool {
    lower.ends_with(".xlsx")
        || lower.ends_with(".xlsm")
        || lower.ends_with(".xls")
        || lower.ends_with(".xlsb")
        || lower.ends_with(".ods")
        || lower.ends_with(".csv")
        || lower.ends_with(".tsv")
}

fn extract_spreadsheet_text(path: &str) -> Result<String, String> {
    let lower = path.to_lowercase();
    if lower.ends_with(".csv") || lower.ends_with(".tsv") {
        ensure_source_file_fits(path)?;
        return std::fs::read_to_string(path).map_err(|e| {
            format!(
                "Could not read spreadsheet text file: {}",
                crate::utils::describe_read_error(&e)
            )
        });
    }

    let mut parts = Vec::new();
    for sheet in read_workbook_sheets(path, &|| false)? {
        match sheet.rows {
            Ok(rows) if rows.is_empty() => {}
            Ok(rows) => {
                let lines: Vec<String> = rows.into_iter().map(|(_, line)| line).collect();
                parts.push(format!("[sheet {}]\n{}", sheet.name, lines.join("\n")));
            }
            Err(error) => parts.push(format!(
                "[sheet {}]\nCould not read sheet: {error}",
                sheet.name
            )),
        }
    }

    if parts.is_empty() {
        Err("Spreadsheet did not contain readable cells.".to_string())
    } else {
        Ok(parts.join("\n\n"))
    }
}

/// One sheet's cells as text, up to the row limit.
struct SheetText {
    name: String,
    /// The sheet's own row number, from 1, with that row's text; blank rows
    /// are left out.
    rows: Result<Vec<(usize, String)>, String>,
    rows_read: usize,
    rows_total: usize,
}

/// `stopped` is checked before each sheet.
fn read_workbook_sheets(path: &str, stopped: &dyn Fn() -> bool) -> Result<Vec<SheetText>, String> {
    let max_rows = spreadsheet_extract_max_rows();
    // Calamine nests the io::Error, so probe the open first: a macOS privacy
    // block then reads as one, not as Calamine's raw EPERM.
    std::fs::File::open(path).map_err(|e| {
        format!(
            "Could not open spreadsheet: {}",
            crate::utils::describe_read_error(&e)
        )
    })?;
    let mut workbook = crate::spreadsheet::open_calamine_workbook(Path::new(path))
        .map_err(|e| format!("Could not open spreadsheet: {e}"))?;
    let names = workbook.sheet_names().to_vec();
    if names.is_empty() {
        return Err("Spreadsheet has no sheets.".to_string());
    }

    let mut sheets = Vec::new();
    for name in names {
        if stopped() {
            return Err("Spreadsheet extraction stopped.".to_string());
        }
        let range = match workbook.worksheet_range(&name) {
            Ok(range) => range,
            Err(error) => {
                sheets.push(SheetText {
                    name,
                    rows: Err(error.to_string()),
                    rows_read: 0,
                    rows_total: 0,
                });
                continue;
            }
        };
        // The range starts at the first used cell, not at row 1.
        let first_row = range.start().map_or(0, |(row, _)| row as usize) + 1;
        let rows = range
            .rows()
            .take(max_rows)
            .enumerate()
            .map(|(index, row)| {
                let line = row
                    .iter()
                    .map(spreadsheet_cell_to_text)
                    .collect::<Vec<_>>()
                    .join(" | ");
                (first_row + index, line)
            })
            .filter(|(_, line)| !line.trim().is_empty())
            .collect();
        sheets.push(SheetText {
            name,
            rows: Ok(rows),
            rows_read: range.height().min(max_rows),
            rows_total: range.height(),
        });
    }
    Ok(sheets)
}

fn spreadsheet_extract_max_rows() -> usize {
    std::env::var("GLASSWORK_SPREADSHEET_MAX_ROWS")
        .or_else(|_| std::env::var("KNOWLEDGE_SPREADSHEET_MAX_ROWS"))
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(2000)
}

fn spreadsheet_cell_to_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => value.to_string(),
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => value.to_string(),
        Data::DateTimeIso(value) | Data::DurationIso(value) => value.clone(),
        Data::Error(value) => format!("#ERROR:{value:?}"),
    }
}

/// Whether this machine can OCR an image: the packaged native engine
/// (macOS Vision), else Tesseract on `PATH`. Probed once per process, so a
/// run start never spawns `tesseract --version`.
pub(crate) fn ocr_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| cfg!(target_os = "macos") || command_exists("tesseract"))
}

/// One rendered page image's recognized text and the engine that read it.
pub(crate) fn ocr_page_image(path: &Path) -> Result<(String, &'static str), String> {
    let extraction = extract_image_ocr_with_backend(path, None)?;
    Ok((extraction.text, extraction.backend))
}

fn extract_image_ocr(path: &str) -> Result<String, String> {
    extract_image_ocr_layout(path, None)
}

fn extract_image_ocr_layout(path: &str, page_number: Option<usize>) -> Result<String, String> {
    let extraction = extract_image_ocr_with_backend(Path::new(path), page_number)?;
    if extraction.text.trim().is_empty() {
        Err("OCR ran, but no text was found in this image.".to_string())
    } else {
        Ok(extraction.text)
    }
}

fn extract_image_ocr_with_backend(
    path: &Path,
    page_number: Option<usize>,
) -> Result<ImageOcrExtraction, String> {
    let native_failure = match native_ocr::extract_image_text(path) {
        Ok(result) => {
            let text = if let Some(page_number) = page_number {
                if result.text.is_empty() {
                    String::new()
                } else {
                    format!("[page {page_number}]\n{}", result.text)
                }
            } else {
                result.text
            };
            return Ok(ImageOcrExtraction {
                text,
                backend: native_ocr::BACKEND,
                confidence: result.confidence,
            });
        }
        Err(error) => error,
    };

    if !command_exists("tesseract") {
        return Err(format!(
            "{native_failure} Tesseract is not available as a fallback."
        ));
    }
    let tsv_output = Command::new("tesseract")
        .args([
            path.to_string_lossy().as_ref(),
            "stdout",
            "-l",
            &ocr_language(),
            "tsv",
        ])
        .output()
        .map_err(|e| format!("Could not run tesseract: {e}"))?;
    if tsv_output.status.success() {
        let tsv = String::from_utf8_lossy(&tsv_output.stdout);
        let text = reconstruct_tesseract_tsv(&tsv, page_number);
        if !text.is_empty() {
            return Ok(ImageOcrExtraction {
                text,
                backend: "tesseract",
                confidence: None,
            });
        }
    }

    let plain_output = Command::new("tesseract")
        .args([
            path.to_string_lossy().as_ref(),
            "stdout",
            "-l",
            &ocr_language(),
        ])
        .output()
        .map_err(|e| format!("Could not run tesseract: {e}"))?;
    if !plain_output.status.success() {
        return Err("Tesseract OCR failed for this image.".to_string());
    }
    let text = String::from_utf8_lossy(&plain_output.stdout)
        .trim()
        .to_string();
    if text.is_empty() {
        Ok(ImageOcrExtraction {
            text,
            backend: "tesseract",
            confidence: None,
        })
    } else if let Some(page_number) = page_number {
        Ok(ImageOcrExtraction {
            text: format!("[page {page_number}]\n{text}"),
            backend: "tesseract",
            confidence: None,
        })
    } else {
        Ok(ImageOcrExtraction {
            text,
            backend: "tesseract",
            confidence: None,
        })
    }
}

/// Join producer-numbered page text and retain exact source character ranges.
/// Page numbers come from the renderer/form-feed boundary, never from OCR
/// body text that could itself contain a page-like label. No bounding box
/// is invented for these page-level fallback spans.
fn combine_pdf_page_text(
    pages: impl IntoIterator<Item = (usize, String)>,
) -> (String, Vec<parse::ParsedTextSpan>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut cursor = 0;
    for (page, body) in pages {
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("\n\n");
            cursor += 2;
        }
        let start = cursor;
        text.push_str(body);
        cursor += body.chars().count();
        spans.push(parse::ParsedTextSpan {
            text: body.into(),
            page_number: Some(page as i64),
            start_char: start,
            end_char: cursor,
            bbox: None,
        });
    }
    (text, spans)
}

fn normalized_pdf_page_text(raw: &str) -> (String, Vec<parse::ParsedTextSpan>) {
    if !raw.contains('\x0C') {
        return combine_pdf_page_text([(1, raw.trim().to_string())]);
    }
    combine_pdf_page_text(raw.split('\x0C').enumerate().filter_map(|(index, page)| {
        let body = page.trim();
        (!body.is_empty()).then(|| (index + 1, format!("[page {}]\n{body}", index + 1)))
    }))
}

#[cfg(test)]
fn normalize_pdf_page_breaks(raw: &str) -> String {
    normalized_pdf_page_text(raw).0
}

fn reconstruct_tesseract_tsv(tsv: &str, page_number: Option<usize>) -> String {
    let mut rows = tsv.lines();
    let header = match rows.next() {
        Some(value) => value.split('\t').collect::<Vec<_>>(),
        None => return String::new(),
    };
    let index_of = |name: &str| header.iter().position(|column| *column == name);
    let block_idx = match index_of("block_num") {
        Some(idx) => idx,
        None => return String::new(),
    };
    let par_idx = match index_of("par_num") {
        Some(idx) => idx,
        None => return String::new(),
    };
    let line_idx = match index_of("line_num") {
        Some(idx) => idx,
        None => return String::new(),
    };
    let conf_idx = match index_of("conf") {
        Some(idx) => idx,
        None => return String::new(),
    };
    let text_idx = match index_of("text") {
        Some(idx) => idx,
        None => return String::new(),
    };
    let left_idx = index_of("left");
    let top_idx = index_of("top");
    let width_idx = index_of("width");
    let height_idx = index_of("height");

    let mut output: Vec<String> = Vec::new();
    let mut current_key: Option<(String, String, String)> = None;
    let mut current_words: Vec<OcrWord> = Vec::new();
    let mut last_block: Option<String> = None;

    for row in rows {
        let columns = row.split('\t').collect::<Vec<_>>();
        if columns.len() <= text_idx {
            continue;
        }
        let text = columns[text_idx].trim();
        if text.is_empty() {
            continue;
        }
        let confidence = columns
            .get(conf_idx)
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(0.0);
        if confidence < 0.0 {
            continue;
        }

        let block = columns
            .get(block_idx)
            .copied()
            .unwrap_or_default()
            .to_string();
        let key = (
            block.clone(),
            columns
                .get(par_idx)
                .copied()
                .unwrap_or_default()
                .to_string(),
            columns
                .get(line_idx)
                .copied()
                .unwrap_or_default()
                .to_string(),
        );
        let left =
            parse_i32_column(&columns, left_idx).unwrap_or((current_words.len() as i32) * 20);
        let top = parse_i32_column(&columns, top_idx).unwrap_or(0);
        let width = parse_i32_column(&columns, width_idx)
            .unwrap_or_else(|| (text.chars().count() as i32 * 8).max(8));
        let height = parse_i32_column(&columns, height_idx).unwrap_or(12);

        if current_key.as_ref() != Some(&key) {
            if !current_words.is_empty() {
                let vertical_gap = ocr_vertical_gap(&current_words, top);
                output.push(format_ocr_line(&current_words));
                current_words.clear();
                let same_or_first_block = last_block.as_ref().is_none_or(|value| value == &block);
                if same_or_first_block && vertical_gap > 24 {
                    output.push(String::new());
                }
            }
            if last_block.as_ref().is_some_and(|value| value != &block) {
                output.push(String::new());
            }
            last_block = Some(block);
            current_key = Some(key);
        }
        current_words.push(OcrWord {
            left,
            top,
            width,
            height,
            text: text.to_string(),
        });
    }

    if !current_words.is_empty() {
        output.push(format_ocr_line(&current_words));
    }

    let text = output
        .join("\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if text.is_empty() {
        String::new()
    } else if let Some(page_number) = page_number {
        format!("[page {page_number}]\n{text}")
    } else {
        text
    }
}

#[derive(Debug, Clone)]
struct OcrWord {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    text: String,
}

fn parse_i32_column(columns: &[&str], index: Option<usize>) -> Option<i32> {
    index
        .and_then(|idx| columns.get(idx))
        .and_then(|value| value.parse::<i32>().ok())
}

fn ocr_vertical_gap(words: &[OcrWord], next_top: i32) -> i32 {
    let line_top = words.iter().map(|word| word.top).min().unwrap_or(0);
    let line_bottom = words
        .iter()
        .map(|word| word.top.saturating_add(word.height.max(1)))
        .max()
        .unwrap_or(line_top);
    next_top.saturating_sub(line_bottom)
}

fn format_ocr_line(words: &[OcrWord]) -> String {
    if words.is_empty() {
        return String::new();
    }
    let mut words = words.to_vec();
    words.sort_by_key(|word| word.left);
    let mut line = String::new();
    let mut previous_right: Option<i32> = None;
    for word in words {
        if line.is_empty() {
            let indent_units = (word.left / 90).clamp(0, 6);
            if indent_units > 0 {
                line.push_str(&"  ".repeat(indent_units as usize));
            }
        } else if let Some(previous) = previous_right {
            let gap = word.left.saturating_sub(previous);
            if gap > 180 {
                line.push_str("  |  ");
            } else if gap > 80 {
                line.push_str("   ");
            } else {
                line.push(' ');
            }
        }
        line.push_str(&word.text);
        previous_right = Some(word.left.saturating_add(word.width.max(1)));
    }
    line
}

fn command_exists(command: &str) -> bool {
    Command::new(command)
        .arg("--version")
        .output()
        .map(|output| {
            output.status.success() || !output.stdout.is_empty() || !output.stderr.is_empty()
        })
        .unwrap_or(false)
}

pub(crate) fn office_xml_to_text(input: &str) -> String {
    // Inline pictures carry no text nodes, so plain tag stripping drops
    // them without a trace and models misread the gap. Label each picture
    // element `[image]`. Only the picture subtree is replaced (`pic:pic`
    // in DOCX drawings, `p:pic` in PPTX slides) so text boxes and other
    // drawing content keep their text.
    let with_images = regex::Regex::new(r"(?s)<pic:pic[ >].*?</pic:pic>|<p:pic[ >].*?</p:pic>")
        .map(|re| re.replace_all(input, " [image] ").to_string())
        .unwrap_or_else(|_| input.to_string());
    // Only STRUCTURAL tags emit whitespace: paragraph/row/shape ends become
    // newlines, explicit tab/break elements become their character. `<w:br>`
    // matches with attributes too (`w:type="page"`); `<w:tab/>` must stay
    // attribute-free so tab-stop DEFINITIONS (`<w:tab w:val=…/>`) emit
    // nothing.
    let with_breaks = with_images
        .replace("</w:p>", "\n")
        .replace("</w:tr>", "\n")
        .replace("</w:tab>", "\t")
        .replace("</a:p>", "\n")
        .replace("</a:tr>", "\n")
        .replace("</p:sp>", "\n")
        .replace("<a:tab/>", "\t")
        .replace("<w:tab/>", "\t")
        .replace("<w:cr/>", "\n")
        .replace("<a:br/>", "\n")
        // Text-box content is not part of its anchor paragraph's text;
        // without a break the box text fuses onto the anchor text.
        .replace("<w:txbxContent>", "\n");
    // Preserve the same Unicode characters as the retained DOCX substrate.
    // ASCII-normalizing a non-breaking hyphen makes a successful native edit
    // fail the generic verifier's exact punctuation check. Positional tabs
    // follow the prose extractor's ordinary whitespace normalization below.
    let with_breaks = regex::Regex::new(r"<w:(noBreakHyphen|softHyphen|ptab)\b[^>]*>")
        .map(|re| {
            re.replace_all(
                &with_breaks,
                |matched: &regex::Captures<'_>| match &matched[1] {
                    "noBreakHyphen" => "\u{2011}",
                    "softHyphen" => "\u{ad}",
                    "ptab" => "\t",
                    _ => unreachable!("the regex lists every token"),
                },
            )
            .to_string()
        })
        .unwrap_or(with_breaks);
    let with_breaks = regex::Regex::new(r"<w:br\b[^>]*>")
        .map(|re| re.replace_all(&with_breaks, "\n").to_string())
        .unwrap_or(with_breaks);
    // <w:sym> carries its character in an attribute (a symbol-font code
    // point); a space placeholder keeps neighbors apart without guessing
    // the glyph.
    let with_breaks = regex::Regex::new(r"<w:sym\b[^>]*>")
        .map(|re| re.replace_all(&with_breaks, " ").to_string())
        .unwrap_or(with_breaks);
    // Every remaining tag is a formatting boundary INSIDE continuous text
    // (run splits, field markers) and must vanish without a trace.
    // Replacing these with a space injected phantom spaces mid-word —
    // "Appendix T" + "hree" read back as "Appendix T hree" — which models
    // then "fix" as typos and artifact_verify miscounts as missing text.
    let without_tags = regex::Regex::new(r"(?s)<[^>]+>")
        .map(|re| re.replace_all(&with_breaks, "").to_string())
        .unwrap_or(with_breaks);
    decode_html_entities(&without_tags)
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decode the complete HTML5 entity set at the source boundary. Web pages,
/// search providers, and Office XML all reach the evidence ledger through
/// this module, so callers should not maintain smaller ad-hoc entity maps.
pub(crate) fn decode_html_entities(input: &str) -> String {
    html_escape::decode_html_entities(input).into_owned()
}

pub(crate) const DEFAULT_FOLDER_INDEX_FILE_LIMIT: usize = 500;
pub(crate) const MAX_FOLDER_INDEX_FILE_LIMIT: usize = 5_000;

pub(crate) fn normalize_folder_file_limit(limit: Option<usize>) -> usize {
    limit
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_FOLDER_INDEX_FILE_LIMIT)
        .min(MAX_FOLDER_INDEX_FILE_LIMIT)
}

pub(crate) fn collect_readable_files(root: &Path, limit: usize) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_readable_files_inner(root, limit, &mut files)?;
    Ok(files)
}

fn collect_readable_files_inner(
    root: &Path,
    limit: usize,
    files: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    if files.len() >= limit {
        return Ok(());
    }

    if root.is_file() {
        if is_readable_text_source(root) {
            files.push(root.to_path_buf());
        }
        return Ok(());
    }

    for entry in std::fs::read_dir(root)? {
        if files.len() >= limit {
            break;
        }
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if should_skip_discovered_path(name) {
            continue;
        }
        if path.is_dir() {
            collect_readable_files_inner(&path, limit, files)?;
        } else if is_readable_text_source(&path) {
            files.push(path);
        }
    }

    Ok(())
}

fn is_readable_text_source(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_lowercase().as_str(),
        "txt"
            | "md"
            | "markdown"
            | "csv"
            | "tsv"
            | "json"
            | "html"
            | "htm"
            | "xml"
            | "yaml"
            | "yml"
            | "log"
            | "pdf"
            | "docx"
            | "pptx"
            | "xlsx"
            | "xlsm"
            | "xls"
            | "xlsb"
            | "ods"
            | "png"
            | "jpg"
            | "jpeg"
            | "tiff"
            | "tif"
            | "webp"
    )
}

fn should_skip_discovered_path(name: &str) -> bool {
    name.starts_with('.')
        || name.starts_with("~$")
        || matches!(name, "node_modules" | "target" | "dist" | "build")
}

/// Project documents are the document-like files users reasonably expect
/// GlassWork's source surfaces to discover in a selected project folder.
/// Discovery intentionally excludes code and generic text here: those stay
/// explicit sources instead of silently turning an entire repository into a
/// document inventory or research book.
pub(crate) fn collect_project_document_files(
    root: &Path,
    limit: usize,
) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_project_document_files_inner(root, limit, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_project_document_files_inner(
    root: &Path,
    limit: usize,
    files: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    if files.len() >= limit {
        return Ok(());
    }
    if root.is_file() {
        if is_project_document_source(root) {
            files.push(root.to_path_buf());
        }
        return Ok(());
    }
    for entry in std::fs::read_dir(root)? {
        if files.len() >= limit {
            break;
        }
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if should_skip_discovered_path(name) {
            continue;
        }
        // Directory enumeration already carries the type on common filesystems.
        // Follow links as before; filesystems without a type can use metadata.
        let is_dir = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        if is_dir {
            if name != "sources" {
                collect_project_document_files_inner(&path, limit, files)?;
            }
        } else if is_project_document_source(&path) {
            files.push(path);
        }
    }
    Ok(())
}

fn is_project_document_source(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "pdf" | "docx" | "pptx" | "xlsx" | "xlsm" | "xls" | "xlsb" | "ods"
    )
}

/// Fetched pages carry site chrome — navigation, menus, language lists,
/// footers — that pollutes retrieval when indexed (link-farm chunks win
/// term matches) and wastes evidence budget. Full HTML documents therefore
/// go through main-content isolation: boilerplate containers are removed
/// wholesale, then block-level segments are kept only when they read like
/// prose (low link density, a few words, not markup soup). Conservative by
/// construction: headings and tables near prose survive, and when little
/// prose remains (link directories, error pages) the whole-page text is
/// returned so nothing is lost.
pub(crate) fn html_to_text(input: &str) -> String {
    if !looks_like_html_document(input) {
        return strip_all_tags(input);
    }
    let isolated = main_content_text(input);
    // A short result usually means a directory or shell rather than prose.
    // Do not compare it to the unfiltered page size: a large ratio is exactly
    // what successful removal of navigation-heavy site chrome should create.
    if isolated.len() < 200 {
        return strip_all_tags(input);
    }
    isolated
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WebPageExtraction {
    pub text: String,
    pub visible_text_chars: usize,
    pub structured_data_items: usize,
    pub strategy: &'static str,
    pub likely_javascript_shell: bool,
}

/// Extracts model- and citation-ready page content behind one bounded API.
/// Static prose, relevant tables, and useful JSON-LD/hydration values are
/// selected together so callers do not need site-specific scraping rules.
pub(crate) fn extract_web_page(
    html: &str,
    focus: Option<&str>,
    max_chars: usize,
) -> WebPageExtraction {
    let visible = html_to_text(html);
    let terms = web_focus_terms(focus);
    let normalized = visible.to_lowercase();
    let likely_javascript_shell = visible.split_whitespace().count() < 30
        || normalized.contains("enable javascript and cookies")
        || normalized.contains("javascript is required")
        || normalized.contains("please enable javascript");
    let structured_budget = max_chars.saturating_div(3).min(4_000);
    let structured = extract_structured_page_data(html, &terms, structured_budget);
    let visible_focus_hits = terms
        .iter()
        .filter(|term| normalized.contains(term.as_str()))
        .count();
    // Hydration data is a fallback for JavaScript shells and sparse pages.
    // Appending it to a healthy article duplicates prose and can surface ad or
    // tracking metadata as stronger-looking evidence than the article itself.
    let use_structured = !structured.text.is_empty()
        && (likely_javascript_shell
            || visible.chars().count() < 200
            || (!terms.is_empty() && visible_focus_hits < terms.len().min(2)));
    let structured_chars = if use_structured {
        structured.text.chars().count()
    } else {
        0
    };
    let visible_budget = max_chars.saturating_sub(structured_chars).max(1_000);
    let visible_text = select_relevant_web_text(&visible, &terms, visible_budget);
    let text = if !use_structured {
        visible_text
    } else if visible_text.is_empty() {
        format!("Structured page data\n{}", structured.text)
    } else {
        format!("{visible_text}\nStructured page data\n{}", structured.text)
    };

    WebPageExtraction {
        text: truncate_web_text(&text, max_chars),
        visible_text_chars: visible.chars().count(),
        structured_data_items: structured.item_count,
        strategy: if use_structured {
            "main_content+structured_json"
        } else {
            "main_content"
        },
        likely_javascript_shell,
    }
}

fn web_focus_terms(focus: Option<&str>) -> Vec<String> {
    const STOPWORDS: [&str; 20] = [
        "about", "after", "also", "and", "are", "can", "current", "does", "for", "from", "how",
        "into", "latest", "the", "their", "this", "today", "what", "when", "with",
    ];
    focus
        .unwrap_or_default()
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| term.len() >= 3 && !STOPWORDS.contains(term))
        .map(str::to_string)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect()
}

fn select_relevant_web_text(text: &str, terms: &[String], max_chars: usize) -> String {
    let blocks = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let compact = blocks.join("\n");
    if compact.chars().count() <= max_chars {
        return compact;
    }
    if terms.is_empty() || blocks.len() <= 1 {
        return truncate_web_text(&compact, max_chars);
    }

    let mut ranked = blocks
        .iter()
        .enumerate()
        .map(|(index, block)| {
            let lower = block.to_lowercase();
            let score = terms
                .iter()
                .map(|term| lower.matches(term).count())
                .sum::<usize>();
            (index, score)
        })
        .filter(|(_, score)| *score > 0)
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));

    let mut selected = std::collections::BTreeSet::new();
    if !blocks.is_empty() {
        selected.insert(0usize);
    }
    let mut selected_chars = blocks.first().map_or(0, String::len);
    for (index, _) in ranked {
        for candidate in [index.saturating_sub(1), index, index.saturating_add(1)] {
            let Some(block) = blocks.get(candidate) else {
                continue;
            };
            if selected.contains(&candidate) {
                continue;
            }
            if selected_chars + block.chars().count() + 1 > max_chars {
                continue;
            }
            selected.insert(candidate);
            selected_chars += block.chars().count() + 1;
        }
    }
    if selected.len() <= 1 {
        return truncate_web_text(&compact, max_chars);
    }
    selected
        .into_iter()
        .filter_map(|index| blocks.get(index))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

struct StructuredPageData {
    text: String,
    item_count: usize,
}

#[derive(Debug)]
struct StructuredCandidate {
    score: usize,
    label: String,
    value: String,
}

fn extract_structured_page_data(
    html: &str,
    focus_terms: &[String],
    max_chars: usize,
) -> StructuredPageData {
    let Ok(script_re) = regex::Regex::new(r"(?is)<script\b([^>]*)>(.*?)</script>") else {
        return StructuredPageData {
            text: String::new(),
            item_count: 0,
        };
    };
    let mut candidates = Vec::new();
    let mut visited = 0usize;
    for captures in script_re.captures_iter(html).take(64) {
        let attributes = captures.get(1).map_or("", |value| value.as_str());
        let attributes_lower = attributes.to_lowercase();
        let carries_json = attributes_lower.contains("application/ld+json")
            || attributes_lower.contains("application/json")
            || attributes_lower.contains("__next_data__")
            || attributes_lower.contains("__nuxt")
            || attributes_lower.contains("__apollo_state__")
            || attributes_lower.contains("__initial_state__")
            || attributes_lower.contains("__preloaded_state__");
        if !carries_json {
            continue;
        }
        let Some(raw) = captures.get(2).map(|value| value.as_str()) else {
            continue;
        };
        let Some(value) = parse_embedded_json(raw) else {
            continue;
        };
        collect_structured_candidates(
            &value,
            &mut Vec::new(),
            focus_terms,
            &mut candidates,
            &mut visited,
            0,
        );
        if visited >= 20_000 {
            break;
        }
    }

    candidates.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.value.len().cmp(&right.value.len()))
    });
    let mut seen = HashSet::new();
    let mut output = String::new();
    let mut item_count = 0usize;
    for candidate in candidates {
        let fingerprint = format!("{}:{}", candidate.label, candidate.value);
        if !seen.insert(fingerprint) {
            continue;
        }
        let line = format!("{}: {}", candidate.label, candidate.value);
        if output.chars().count() + line.chars().count() + 1 > max_chars {
            continue;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        let _ = write!(output, "{line}");
        item_count += 1;
        if item_count >= 24 {
            break;
        }
    }
    StructuredPageData {
        text: output,
        item_count,
    }
}

fn parse_embedded_json(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim().trim_end_matches(';').trim();
    if let Ok(value) = serde_json::from_str(trimmed) {
        return Some(value);
    }
    let object = trimmed
        .find('{')
        .zip(trimmed.rfind('}'))
        .filter(|(start, end)| start < end)
        .and_then(|(start, end)| serde_json::from_str(&trimmed[start..=end]).ok());
    object.or_else(|| {
        trimmed
            .find('[')
            .zip(trimmed.rfind(']'))
            .filter(|(start, end)| start < end)
            .and_then(|(start, end)| serde_json::from_str(&trimmed[start..=end]).ok())
    })
}

fn collect_structured_candidates(
    value: &serde_json::Value,
    path: &mut Vec<String>,
    focus_terms: &[String],
    candidates: &mut Vec<StructuredCandidate>,
    visited: &mut usize,
    depth: usize,
) {
    if depth > 14 || *visited >= 20_000 {
        return;
    }
    *visited += 1;
    match value {
        serde_json::Value::Object(object) => {
            for (key, child) in object {
                path.push(key.clone());
                collect_structured_candidates(
                    child,
                    path,
                    focus_terms,
                    candidates,
                    visited,
                    depth + 1,
                );
                path.pop();
            }
        }
        serde_json::Value::Array(values) => {
            for child in values.iter().take(200) {
                collect_structured_candidates(
                    child,
                    path,
                    focus_terms,
                    candidates,
                    visited,
                    depth + 1,
                );
            }
        }
        serde_json::Value::String(raw) => {
            add_structured_candidate(raw, path, focus_terms, candidates);
        }
        serde_json::Value::Number(number) => {
            add_structured_candidate(&number.to_string(), path, focus_terms, candidates);
        }
        _ => {}
    }
}

fn add_structured_candidate(
    raw: &str,
    path: &[String],
    focus_terms: &[String],
    candidates: &mut Vec<StructuredCandidate>,
) {
    const MEANINGFUL_FIELDS: [&str; 21] = [
        "articlebody",
        "body",
        "content",
        "date",
        "description",
        "event",
        "headline",
        "market",
        "name",
        "odds",
        "offer",
        "player",
        "price",
        "probability",
        "result",
        "status",
        "summary",
        "team",
        "text",
        "time",
        "title",
    ];
    let decoded = decode_html_entities(raw);
    let value = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.len() < 2 {
        return;
    }
    let path_segments = path
        .iter()
        .map(|segment| {
            segment
                .chars()
                .filter(|character| character.is_ascii_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        })
        .collect::<Vec<_>>();
    const TECHNICAL_FIELDS: [&str; 12] = [
        "admeta",
        "analytics",
        "contenti13n",
        "ctopid",
        "hashtag",
        "jarvisallowlist",
        "normalizedtags",
        "siteattribute",
        "spaceid",
        "tracking",
        "wikitopics",
        "yahooanalytics",
    ];
    if path_segments
        .iter()
        .any(|segment| TECHNICAL_FIELDS.contains(&segment.as_str()))
    {
        return;
    }
    let path_text = path_segments.join(".");
    let value_lower = value.to_lowercase();
    let meaningful = MEANINGFUL_FIELDS
        .iter()
        .filter(|field| path_segments.iter().any(|segment| segment == **field))
        .count();
    let focus = focus_terms
        .iter()
        .filter(|term| path_text.contains(term.as_str()) || value_lower.contains(term.as_str()))
        .count();
    let machine_syntax = value
        .chars()
        .filter(|character| matches!(character, '=' | '_' | '{' | '}' | '[' | ']' | '"'))
        .count();
    if (meaningful == 0 && focus < 2)
        || (value.contains('=') && machine_syntax * 12 > value.chars().count().max(1))
    {
        return;
    }
    let label = path
        .iter()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join(".");
    candidates.push(StructuredCandidate {
        score: focus * 8 + meaningful * 3 + usize::from(value.chars().any(|ch| ch.is_numeric())),
        label: if label.is_empty() {
            "value".to_string()
        } else {
            label
        },
        value: if value.chars().count() > 1_200 && !focus_terms.is_empty() {
            select_relevant_web_text(&value.replace(". ", ".\n"), focus_terms, 1_200)
        } else {
            truncate_web_text(&value, 1_200)
        },
    });
}

fn truncate_web_text(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let keep = max_chars.saturating_sub(15);
    format!(
        "{}...[truncated]",
        input.chars().take(keep).collect::<String>()
    )
}

fn strip_all_tags(input: &str) -> String {
    // This path runs for every prose/table block and link. Compiling these
    // constant expressions per block dominates large financial filings.
    static SCRIPTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<script.*?</script>").expect("static script regex")
    });
    static STYLES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<style.*?</style>").expect("static style regex")
    });
    let without_scripts = SCRIPTS.replace_all(input, " ");
    let without_styles = STYLES.replace_all(&without_scripts, " ");
    let without_tags = strip_html_tags(&without_styles);
    decode_html_entities(&without_tags)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Remove HTML tags without treating `>` inside a quoted attribute as the
/// end of the tag. Wikimedia's Parsoid HTML stores template source in a
/// `data-mw` attribute that can contain comments ending in `-->`; a regex
/// like `<[^>]+>` exposes the rest of that JSON/wikitext as visible prose.
fn strip_html_tags(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut in_tag = false;
    let mut quote = None;

    for ch in input.chars() {
        if !in_tag {
            if ch == '<' {
                in_tag = true;
            } else {
                output.push(ch);
            }
            continue;
        }

        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
            continue;
        }

        match ch {
            '\'' | '"' => quote = Some(ch),
            '>' => {
                in_tag = false;
                output.push(' ');
            }
            _ => {}
        }
    }

    output
}

fn looks_like_html_document(input: &str) -> bool {
    let head: String = input.chars().take(4096).collect::<String>().to_lowercase();
    head.contains("<!doctype html")
        || head.contains("<html")
        || head.contains("<body")
        || head.contains("<div")
        || head.contains("<p>")
}

/// Containers that are chrome by definition, removed with their contents.
const BOILERPLATE_TAGS: [&str; 9] = [
    "script", "style", "noscript", "svg", "nav", "header", "footer", "aside", "form",
];

fn main_content_text(input: &str) -> String {
    let mut html = input.to_string();
    for tag in BOILERPLATE_TAGS {
        if let Ok(re) = regex::Regex::new(&format!(r"(?is)<{tag}\b.*?</{tag}>")) {
            html = re.replace_all(&html, " ").to_string();
        }
    }
    if let Ok(re) = regex::Regex::new(r"(?s)<!--.*?-->") {
        html = re.replace_all(&html, " ").to_string();
    }

    let (Ok(block_split), Ok(link_re), Ok(heading_re)) = (
        // Rows (tr) are boundaries, cells (td/th) are not — splitting on
        // cells would atomize tables into one-word blocks that the prose
        // filter drops.
        regex::Regex::new(
            r"(?i)</(?:p|div|li|ul|ol|table|tr|section|article|h[1-6]|dd|dt|blockquote|figcaption)>|<br\s*/?>",
        ),
        regex::Regex::new(r"(?is)<a\b[^>]*>(.*?)</a>"),
        regex::Regex::new(r"(?is)<h[1-6]\b"),
    ) else {
        return strip_all_tags(&html);
    };
    block_split
        .split(&html)
        .filter_map(|block| prose_block_text(block, &link_re, &heading_re))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The block's plain text when it reads like content, None when it reads
/// like chrome. Signals, in order of reliability: link density (menus and
/// language lists are links), markup noise (leaked wikitext/JSON is brace
/// and quote soup), and a minimum word count for non-headings.
fn prose_block_text(
    block_html: &str,
    link_re: &regex::Regex,
    heading_re: &regex::Regex,
) -> Option<String> {
    let text = strip_all_tags(block_html);
    if text.is_empty() {
        return None;
    }
    let total_chars = text.chars().count();
    let link_chars: usize = link_re
        .captures_iter(block_html)
        .filter_map(|caps| caps.get(1))
        .map(|inner| strip_all_tags(inner.as_str()).chars().count())
        .sum();
    let link_density = link_chars as f32 / total_chars as f32;
    let markup_noise = text
        .chars()
        .filter(|ch| matches!(ch, '{' | '}' | '"' | '[' | ']' | '|' | '<' | '>'))
        .count() as f32
        / total_chars as f32;
    let words = text.split_whitespace().count();

    let is_table_row = block_html.to_ascii_lowercase().contains("<tr");
    let keep = if heading_re.is_match(block_html) {
        link_density <= 0.6
    } else if is_table_row {
        words >= 2 && link_density <= 0.5 && markup_noise < 0.12
    } else {
        words >= 4 && link_density <= 0.5 && markup_noise < 0.12
    };
    keep.then_some(text)
}

pub(crate) fn url_fetch_target(locator: &str) -> String {
    github_blob_raw_url(locator).unwrap_or_else(|| locator.to_string())
}

pub(crate) async fn url_fetch_text(locator: &str) -> Result<String, String> {
    url_fetch_text_with(crate::utils::http::shared_http_client(), locator).await
}

/// [`url_fetch_text`] through `client`: the agent's sources go through
/// the run's web-policy client (`WebAccess::http_client`).
pub(crate) async fn url_fetch_text_with(
    client: &reqwest::Client,
    locator: &str,
) -> Result<String, String> {
    let target = url_fetch_target(locator);
    let response = client.get(&target).send().await.map_err(|error| {
        match crate::agent::web_access::private_address_refusal(&error) {
            Some(refusal) => format!("Source URL fetch blocked: {refusal}"),
            None => format!("Could not fetch URL: {error}"),
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(url_fetch_status_error(locator, status));
    }

    let body = read_capped_body(response).await?;
    let text = extract_web_page(&body, None, 500_000).text;
    ensure_importable_url_text(locator, &text)?;
    Ok(text)
}

/// A response body read chunk by chunk, refused past the cap: a server
/// that never stops sending cannot fill memory. `Content-Length` is checked
/// first only as a fast refusal; the count is what holds.
async fn read_capped_body(mut response: reqwest::Response) -> Result<String, String> {
    let too_large = || {
        format!(
            "The page is larger than {} MB; it was not indexed.",
            MAX_URL_BODY_BYTES / (1024 * 1024)
        )
    };
    if response
        .content_length()
        .is_some_and(|length| length > MAX_URL_BODY_BYTES as u64)
    {
        return Err(too_large());
    }
    // The declared charset, as `Response::text` reads it; UTF-8 otherwise.
    let encoding = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .and_then(|media| {
            encoding_rs::Encoding::for_label(media.get_param(mime::CHARSET)?.as_str().as_bytes())
        })
        .unwrap_or(encoding_rs::UTF_8);
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Could not read URL response: {error}"))?
    {
        if body.len() + chunk.len() > MAX_URL_BODY_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(encoding.decode(&body).0.into_owned())
}

fn url_fetch_status_error(locator: &str, status: reqwest::StatusCode) -> String {
    let help = match status {
        reqwest::StatusCode::FORBIDDEN
        | reqwest::StatusCode::UNAUTHORIZED
        | reqwest::StatusCode::TOO_MANY_REQUESTS => {
            " The site appears to be blocking automated fetches; open it in your browser and save/capture the page, or paste the text as a source."
        }
        _ => "",
    };
    format!(
        "Could not import {locator}: the server returned HTTP {} instead of source content.{help}",
        status.as_u16()
    )
}

pub(crate) fn ensure_importable_url_text(locator: &str, text: &str) -> Result<(), String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.trim().is_empty() {
        return Err(format!(
            "Could not import {locator}: the page did not contain readable text."
        ));
    }
    let lower = normalized.to_lowercase();
    let looks_like_access_denied = lower.contains("access denied")
        && (lower.contains("reference #")
            || lower.contains("reference&#32;&#35;")
            || lower.contains("reference&#35;")
            || lower.contains("you don't have permission")
            || lower.contains("you don&#39;t have permission")
            || lower.contains("you don&apos;t have permission")
            || lower.contains("you do not have permission")
            || lower.contains("edgesuite.net")
            || lower.contains("edgesuite&#46;net")
            || lower.contains("akamai"));
    let looks_like_cloudflare_block =
        lower.contains("attention required") && lower.contains("cloudflare");
    let looks_like_bot_block = lower.contains("verify you are human")
        || lower.contains("enable javascript and cookies")
        || lower.contains("automated access");

    if looks_like_access_denied || looks_like_cloudflare_block || looks_like_bot_block {
        return Err(format!(
            "Could not import {locator}: the page returned an access-denied or anti-bot response instead of source content. Open it in your browser and save/capture the page, or paste the text as a source."
        ));
    }
    Ok(())
}

fn github_blob_raw_url(locator: &str) -> Option<String> {
    let parsed = url::Url::parse(locator).ok()?;
    if parsed.host_str()?.to_lowercase() != "github.com" {
        return None;
    }

    let segments: Vec<_> = parsed.path_segments()?.collect();
    if segments.len() < 5 || segments.get(2)? != &"blob" {
        return None;
    }

    let owner = segments.first()?;
    let repo = segments.get(1)?;
    let branch = segments.get(3)?;
    let path = segments[4..].join("/");
    if owner.is_empty() || repo.is_empty() || branch.is_empty() || path.is_empty() {
        return None;
    }

    Some(format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{path}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A part that expands past the cap is refused through the counting
    /// limit, whatever size the archive declares for it.
    #[test]
    fn an_office_part_that_expands_past_the_cap_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bomb.docx");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("word/document.xml", options).unwrap();
        let block = vec![b' '; 1024 * 1024];
        for _ in 0..=(MAX_OFFICE_PART_BYTES / block.len() as u64) {
            zip.write_all(&block).unwrap();
        }
        zip.finish().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() < 1024 * 1024);

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let error = read_office_part(&mut archive, "word/document.xml", "DOCX").unwrap_err();
        assert!(error.contains("expands past 64 MB"), "{error}");
    }

    #[tokio::test]
    async fn a_page_body_past_the_cap_is_refused_and_a_declared_charset_is_decoded() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        async fn serve(head: &'static str, body: Vec<u8>) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 2048];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
            format!("http://{address}/")
        }
        // No Content-Length: only the running count can refuse it.
        let endless = serve(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n",
            vec![b'a'; MAX_URL_BODY_BYTES + 1024],
        )
        .await;
        let response = reqwest::get(&endless).await.unwrap();
        let error = read_capped_body(response).await.unwrap_err();
        assert!(error.contains("larger than 32 MB"), "{error}");

        for header in [
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=ISO-8859-1\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; Charset=\"ISO-8859-1\"\r\nConnection: close\r\n\r\n",
        ] {
            let latin1 = serve(header, vec![b'c', b'a', b'f', 0xE9]).await;
            let response = reqwest::get(&latin1).await.unwrap();
            assert_eq!(read_capped_body(response).await.unwrap(), "café");
        }
    }

    #[test]
    fn repeated_html_blocks_keep_exact_text_without_recompiling_regexes() {
        let blocks = [
            "<tr><td>Revenue</td><td>$33,242 &amp; €12</td></tr>",
            "<p title='a > b'>Cash &lt; debt</p><script>secret()</script>",
            "<style>.x {color:red}</style><p>利益 100</p>",
        ];
        let baseline = |input: &str| {
            let scripts = regex::Regex::new(r"(?is)<script.*?</script>")
                .unwrap()
                .replace_all(input, " ")
                .to_string();
            let styles = regex::Regex::new(r"(?is)<style.*?</style>")
                .unwrap()
                .replace_all(&scripts, " ")
                .to_string();
            decode_html_entities(&strip_html_tags(&styles))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let started = std::time::Instant::now();
        let old: Vec<_> = blocks
            .iter()
            .cycle()
            .take(1000)
            .map(|block| baseline(block))
            .collect();
        let before = started.elapsed();
        let started = std::time::Instant::now();
        let new: Vec<_> = blocks
            .iter()
            .cycle()
            .take(1000)
            .map(|block| strip_all_tags(block))
            .collect();
        eprintln!(
            "1000 HTML blocks: old={before:?}, reused={:?}",
            started.elapsed()
        );
        assert_eq!(old, new);
        // Timings are observations, not a machine-dependent correctness gate.
        let html = format!(
            "<html><body><table>{}</table></body></html>",
            blocks[0].repeat(1000)
        );
        let text = html_to_text(&html);
        assert_eq!(text.matches("Revenue").count(), 1000);
    }

    #[test]
    fn folder_file_limit_defaults_above_legacy_cap_and_can_be_overridden() {
        let default_limit = normalize_folder_file_limit(None);
        assert!(default_limit > 120);
        assert_eq!(default_limit, DEFAULT_FOLDER_INDEX_FILE_LIMIT);
        assert_eq!(
            normalize_folder_file_limit(Some(0)),
            DEFAULT_FOLDER_INDEX_FILE_LIMIT
        );
        assert_eq!(normalize_folder_file_limit(Some(7)), 7);
        assert_eq!(
            normalize_folder_file_limit(Some(MAX_FOLDER_INDEX_FILE_LIMIT + 1)),
            MAX_FOLDER_INDEX_FILE_LIMIT
        );
    }

    #[test]
    fn decodes_html5_entities_in_visible_and_structured_web_text() {
        let html = r#"<!doctype html><html><body><main>
            <h1>England&#039;s record</h1>
            <p>&ldquo;Don&rsquo;t overload the washer&rdquo; at 130&deg;F.</p>
            <p>This paragraph provides enough additional prose for main-content isolation.</p>
            </main><script type="application/ld+json">
            {"description":"Use fragrance&ndash;free detergent &amp; rinse well."}
            </script></body></html>"#;

        let extraction = extract_web_page(html, Some("detergent washer temperature"), 12_000);

        assert!(extraction.text.contains("England's record"));
        assert!(extraction
            .text
            .contains("“Don’t overload the washer” at 130°F"));
        assert!(!extraction.text.contains("&#039;"));
        assert!(!extraction.text.contains("&rsquo;"));
        assert!(!extraction.text.contains("&deg;"));
    }

    #[test]
    fn extracts_word_document_text_from_an_indexed_folder() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("research");
        std::fs::create_dir_all(&nested).unwrap();
        let path = nested.join("GlassWork overview.docx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(
            br#"<w:document><w:body><w:p><w:r><w:t>GlassWork is a desktop AI command center.</w:t></w:r></w:p><w:p><w:r><w:t>It supports grounded research.</w:t></w:r></w:p></w:body></w:document>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let files = collect_readable_files(dir.path(), 10).expect("scan folder");
        assert_eq!(files, vec![path.clone()]);
        let text = extract_docx_text(&path.to_string_lossy()).expect("extract DOCX");
        assert!(text.contains("GlassWork is a desktop AI command center."));
        assert!(text.contains("It supports grounded research."));
    }

    #[test]
    fn labels_inline_pictures_as_image_and_keeps_text_box_text() {
        let docx_xml = r#"<w:document><w:body><w:p><w:r><w:t>Before the figure.</w:t></w:r><w:r><w:drawing><wp:inline><a:graphic><a:graphicData><pic:pic><pic:nvPicPr/><pic:blipFill><a:blip r:embed="rId4"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r><w:r><w:t>After the figure.</w:t></w:r></w:p><w:p><w:r><w:drawing><wp:anchor><a:graphic><a:graphicData><wps:wsp><wps:txbx><w:txbxContent><w:p><w:r><w:t>Callout text survives.</w:t></w:r></w:p></w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p></w:body></w:document>"#;

        let text = office_xml_to_text(docx_xml);

        assert!(
            text.contains("Before the figure. [image] After the figure."),
            "inline picture should be labeled in place: {text}"
        );
        assert!(text.contains("Callout text survives."));
        assert!(!text.contains("rId4"));

        let pptx_xml = r#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Slide title</a:t></a:r></a:p></p:txBody></p:sp><p:pic><p:nvPicPr/><p:blipFill><a:blip r:embed="rId2"/></p:blipFill></p:pic></p:spTree></p:cSld></p:sld>"#;

        let slide_text = office_xml_to_text(pptx_xml);

        assert!(slide_text.contains("Slide title"));
        assert!(slide_text.contains("[image]"));
        assert!(!slide_text.contains("rId2"));
    }

    /// Regression for the phantom-space defect: Word/PowerPoint split
    /// continuous text across formatting runs at arbitrary character
    /// boundaries, and replacing those run tags with spaces fabricated
    /// typos ("Appendix T hree") that poisoned document_read AND
    /// artifact_verify. Run boundaries must vanish without a trace.
    #[test]
    fn multi_run_text_extracts_without_phantom_spaces() {
        let docx_xml = r#"<w:document><w:body><w:p><w:r><w:rPr><w:i/></w:rPr><w:t>Appendix T</w:t></w:r><w:r><w:t>hree</w:t></w:r></w:p><w:p><w:r><w:t>NotebookLM</w:t></w:r><w:r><w:t xml:space="preserve">. </w:t></w:r><w:r><w:t>Next sentence.</w:t></w:r></w:p></w:body></w:document>"#;

        let text = office_xml_to_text(docx_xml);

        assert!(
            text.contains("Appendix Three"),
            "split runs must rejoin without a phantom space: {text}"
        );
        assert!(
            text.contains("NotebookLM. Next sentence."),
            "punctuation-only runs must stay attached: {text}"
        );

        let pptx_xml = r#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:rPr b="1"/><a:t>Quarterly re</a:t></a:r><a:r><a:t>sults</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;

        let slide_text = office_xml_to_text(pptx_xml);

        assert!(
            slide_text.contains("Quarterly results"),
            "split slide runs must rejoin: {slide_text}"
        );
    }

    /// Character-bearing empty elements must not vanish and glue their
    /// neighbors: `<w:noBreakHyphen/>` reads back as a hyphen, `<w:sym/>`
    /// (character lives in an attribute) leaves a space placeholder, and
    /// inline text-box content breaks away from its anchor text.
    #[test]
    fn character_bearing_empty_elements_keep_text_apart() {
        let docx_xml = r#"<w:document><w:body><w:p><w:r><w:t>call 555</w:t></w:r><w:r><w:noBreakHyphen/></w:r><w:r><w:t>1234</w:t></w:r></w:p><w:p><w:r><w:t>Item</w:t></w:r><w:r><w:sym w:font="Wingdings" w:char="F0E0"/></w:r><w:r><w:t>next</w:t></w:r></w:p><w:p><w:r><w:t>Anchor text</w:t></w:r><w:r><w:drawing><wp:anchor><a:graphic><a:graphicData><wps:wsp><wps:txbx><w:txbxContent><w:p><w:r><w:t>Box text</w:t></w:r></w:p></w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p></w:body></w:document>"#;

        let text = office_xml_to_text(docx_xml);

        assert!(
            text.contains("call 555\u{2011}1234"),
            "no-break hyphen must read back as a hyphen: {text}"
        );
        assert!(
            text.contains("Item next"),
            "w:sym must leave a placeholder space: {text}"
        );
        assert!(
            !text.contains("Itemnext"),
            "w:sym must not fuse text: {text}"
        );
        assert!(
            !text.contains("Anchor textBox"),
            "text-box content must not fuse onto anchor text: {text}"
        );
        assert!(text.contains("Anchor text"), "{text}");
        assert!(text.contains("Box text"), "{text}");
    }

    #[tokio::test]
    async fn docx_character_tokens_agree_with_retained_text_in_generic_extraction() {
        use crate::glass_docx::{
            DocxCreateSpec, DocxDocument, DocxNewParagraph, DocxOperation, DocxTransaction,
        };
        let source = DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![DocxNewParagraph {
                text: "placeholder".into(),
                style: None,
            }],
            ..Default::default()
        })
        .unwrap();
        let xml = source
            .semantic_parts()
            .unwrap()
            .into_iter()
            .find(|(part, _)| part == "word/document.xml")
            .unwrap()
            .1;
        let dir = tempfile::tempdir().unwrap();
        for token in [
            "<w:noBreakHyphen/>",
            "<w:noBreakHyphen />",
            "<w:noBreakHyphen></w:noBreakHyphen>",
        ] {
            let xml = xml.replace("placeholder", &format!("Form 10</w:t>{token}<w:t>Q and co</w:t><w:softHyphen/><w:t>operated</w:t><w:ptab w:alignment=\"left\" w:relativeTo=\"margin\" w:leader=\"none\"/><w:t>fully."));
            let (document, receipt) = source
                .apply(&DocxTransaction {
                    base_revision: Some(source.revision().clone()),
                    author: None,
                    date: None,
                    track_changes: false,
                    edits: vec![DocxOperation::PatchPart {
                        part: "word/document.xml".into(),
                        xml,
                    }],
                })
                .unwrap();
            assert!(receipt.verification.passed);
            let path = dir.path().join("filing.docx");
            std::fs::write(&path, document.source_bytes()).unwrap();
            let extracted = extract_docx_text(path.to_str().unwrap()).unwrap();
            let canonical = document
                .plain_text()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(
                extracted, canonical,
                "generic and canonical readers must agree: {token}"
            );
            assert!(extracted.contains("Form 10\u{2011}Q"));
            assert!(extracted.contains("co\u{ad}operated fully."));
            let verified = crate::agent::artifact_verify_tool::verify_artifact(
                &path,
                &["Form 10\u{2011}Q".into()],
                false,
                None,
            )
            .await
            .unwrap();
            assert_eq!(verified["expectedText"][0]["found"], true, "{verified}");
            assert_eq!(verified["ok"], true, "{verified}");
        }
    }

    /// The structural tag set must keep separating text after the
    /// phantom-space fix: paragraph ends, tabs, and breaks (page breaks
    /// carry attributes) still divide words that must not fuse.
    #[test]
    fn structural_tags_still_separate_extracted_text() {
        let docx_xml = r#"<w:document><w:body><w:p><w:r><w:t>First paragraph.</w:t></w:r></w:p><w:p><w:r><w:t>Second paragraph.</w:t></w:r></w:p><w:p><w:r><w:t>Col1</w:t><w:tab/><w:t>Col2</w:t></w:r></w:p><w:p><w:r><w:t>Line one</w:t><w:br/><w:t>Line two</w:t></w:r></w:p><w:p><w:r><w:t>Page one</w:t><w:br w:type="page"/><w:t>Page two</w:t></w:r></w:p></w:body></w:document>"#;

        let text = office_xml_to_text(docx_xml);
        let lines: Vec<&str> = text.lines().collect();

        assert_eq!(lines[0], "First paragraph.");
        assert_eq!(lines[1], "Second paragraph.");
        assert_eq!(lines[2], "Col1 Col2", "tab still separates: {text}");
        assert_eq!(lines[3], "Line one");
        assert_eq!(lines[4], "Line two");
        assert_eq!(lines[5], "Page one", "attributed w:br still breaks: {text}");
        assert_eq!(lines[6], "Page two");
    }

    #[test]
    fn project_document_collection_skips_word_lock_files_and_generated_sources() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("GlassWork overview.docx"), b"document").unwrap();
        std::fs::write(dir.path().join("~$assWork overview.docx"), b"lock").unwrap();
        let sources = dir.path().join("sources");
        std::fs::create_dir_all(&sources).unwrap();
        std::fs::write(sources.join("snapshot.pdf"), b"snapshot").unwrap();

        let files = collect_project_document_files(dir.path(), 10).expect("scan documents");

        assert_eq!(files, vec![dir.path().join("GlassWork overview.docx")]);
    }

    #[test]
    fn readable_file_collection_uses_configured_limit() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..130 {
            let path = dir.path().join(format!("doc-{index:03}.md"));
            std::fs::write(path, format!("Document {index}")).unwrap();
        }

        let files = collect_readable_files(dir.path(), normalize_folder_file_limit(Some(125)))
            .expect("collect readable files");

        assert_eq!(files.len(), 125);
    }

    #[test]
    fn normalizes_pdf_page_breaks_into_page_markers() {
        let text = normalize_pdf_page_breaks("First page\x0CSecond page\x0C");

        assert!(text.contains("[page 1]\nFirst page"));
        assert!(text.contains("[page 2]\nSecond page"));
    }

    #[test]
    fn reconstructs_tesseract_tsv_layout_by_line_and_block() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
5\t1\t1\t1\t1\t1\t0\t0\t10\t10\t90\tHello\n\
5\t1\t1\t1\t1\t2\t11\t0\t10\t10\t89\tworld\n\
5\t1\t1\t1\t2\t1\t0\t14\t10\t10\t91\tNext\n\
5\t1\t2\t1\t1\t1\t0\t40\t10\t10\t92\tBlock";

        let text = reconstruct_tesseract_tsv(tsv, Some(3));

        assert_eq!(text, "[page 3]\nHello world\nNext\n\nBlock");
    }

    #[test]
    fn reconstructs_tesseract_tsv_wide_gaps_as_table_columns() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
5\t1\t1\t1\t1\t1\t0\t0\t10\t10\t90\tRevenue\n\
5\t1\t1\t1\t1\t2\t260\t0\t10\t10\t89\t$100\n\
5\t1\t1\t1\t2\t1\t0\t14\t10\t10\t91\tCosts\n\
5\t1\t1\t1\t2\t2\t260\t14\t10\t10\t92\t$40";

        let text = reconstruct_tesseract_tsv(tsv, None);

        assert!(text.contains("Revenue  |  $100"));
        assert!(text.contains("Costs  |  $40"));
    }

    #[test]
    fn reconstructs_tesseract_tsv_with_word_widths_and_vertical_gaps() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
5\t1\t1\t1\t1\t1\t0\t0\t190\t10\t90\tLongHeading\n\
5\t1\t1\t1\t1\t2\t260\t0\t10\t10\t89\tValue\n\
5\t1\t1\t1\t2\t1\t90\t80\t10\t10\t91\tIndented";

        let text = reconstruct_tesseract_tsv(tsv, None);

        assert!(text.contains("LongHeading Value"));
        assert!(!text.contains("LongHeading  |  Value"));
        assert!(text.contains("\n\n  Indented"));
    }

    #[test]
    fn uses_raw_github_content_for_blob_urls() {
        assert_eq!(
            url_fetch_target(
                "https://github.com/mattpocock/skills/blob/main/skills/engineering/codebase-design/SKILL.md"
            ),
            "https://raw.githubusercontent.com/mattpocock/skills/main/skills/engineering/codebase-design/SKILL.md"
        );
        assert_eq!(
            url_fetch_target("https://example.com/doc.md"),
            "https://example.com/doc.md"
        );
    }

    #[test]
    fn url_import_rejects_akamai_access_denied_pages() {
        let text = html_to_text(
            r#"
            <HTML><HEAD><TITLE>Access Denied</TITLE></HEAD><BODY>
            <H1>Access Denied</H1>
            You don't have permission to access
            "http&#58;&#47;&#47;select&#46;schoolspecialty&#46;com&#47;physical&#45;education&#45;sport"
            on this server.
            <P>Reference&#32;&#35;18&#46;a5e82d17&#46;1782497621&#46;cda0868</P>
            <P>https&#58;&#47;&#47;errors&#46;edgesuite&#46;net&#47;18&#46;a5e82d17&#46;1782497621&#46;cda0868</P>
            </BODY></HTML>
            "#,
        );

        let error = ensure_importable_url_text("https://www.example.com", &text)
            .expect_err("access-denied pages should not be indexed");

        assert!(error.contains("access-denied"));
    }

    #[test]
    fn url_import_accepts_regular_page_text() {
        ensure_importable_url_text(
            "https://example.com",
            "Example Domain This domain is for use in illustrative examples.",
        )
        .expect("regular source text should be importable");
    }

    #[test]
    fn html_to_text_isolates_main_content_from_site_chrome() {
        // Miniature of the Wikipedia regression: nav chrome, a link-farm
        // language list, and a wikitext JSON leak surrounded real prose.
        let prose_a = "The Wimbledon Championships is a tennis tournament organised annually by the All England Lawn Tennis and Croquet Club in London since the summer of 1877.";
        let prose_b = "The club was founded on 23 July 1868 and lawn tennis was added to its activities in 1876, with the first championship held the following year.";
        let html = format!(
            r##"<!doctype html><html><body>
            <nav><ul><li><a href="/">Main page</a></li><li><a href="/contents">Contents</a></li><li><a href="/random">Random article</a></li></ul></nav>
            <div><a href="#c">Jump to content</a></div>
            <ul><li><a href="/uz">ўзбекча</a></li><li><a href="/vi">Tiếng Việt</a></li><li><a href="/yo">Yorùbá</a></li><li><a href="/zh">中文</a></li></ul>
            <div>D":{{"wt":"[[Elizabeth Ryan]] (12)"}},"Mixed Draw":{{"wt":"32"}},"Mixed Recent":{{"wt":"[[Mixed doubles]]"}}</div>
            <h2>History <a href="/edit">edit</a></h2>
            <p>{prose_a}</p>
            <p>{prose_b}</p>
            <table><tr><td>Revenue</td><td>1,234</td><td>1,100</td><td>987</td></tr></table>
            <footer><a href="/about">About</a> <a href="/privacy">Privacy policy</a></footer>
            </body></html>"##
        );

        let text = html_to_text(&html);

        assert!(text.contains(prose_a), "prose must survive: {text}");
        assert!(text.contains(prose_b));
        assert!(text.contains("History"), "headings must survive");
        assert!(
            text.contains("Revenue 1,234 1,100 987"),
            "tables must survive: {text}"
        );
        assert!(!text.contains("Main page"), "nav chrome must go: {text}");
        assert!(!text.contains("Jump to content"));
        assert!(!text.contains("Tiếng Việt"), "language lists must go");
        assert!(!text.contains("Mixed Draw"), "wikitext leaks must go");
        assert!(!text.contains("Privacy policy"), "footers must go");
    }

    #[test]
    fn html_to_text_does_not_expose_wikimedia_data_mw_attributes() {
        let html = r##"<!doctype html><html><body><main>
            <span class="mw-empty-elt" typeof="mw:Transclusion"
              data-mw='{"parts":[{"template":{"params":{
                "Othertournaments":{"wt":"Yes"},
                "currentdoublesranking":{"wt":"<!-- ONLY UPDATE ON MONDAYS -->"},
                "module":{"wt":"{{infobox person|embed=yes}}"}
              }}}]}'>
              Jannik Sinner is an Italian professional tennis player.
            </span>
            <p>He was born on 16 August 2001 and turned professional in 2018.</p>
            <p>He began playing on the ITF Men's Circuit before receiving ATP Challenger wild cards.</p>
            <p>These additional sentences keep the article extraction on its main-content path.</p>
            </main></body></html>"##;

        let text = html_to_text(html);

        assert!(text.contains("Jannik Sinner is an Italian professional tennis player."));
        assert!(text.contains("He was born on 16 August 2001"));
        assert!(
            !text.contains("Othertournaments"),
            "data-mw JSON must stay hidden: {text}"
        );
        assert!(!text.contains("ONLY UPDATE ON MONDAYS"));
        assert!(!text.contains("infobox person"));
    }

    #[test]
    fn html_to_text_falls_back_when_isolation_strips_too_much() {
        // A link directory has no prose; the whole-page text must come back
        // rather than an empty result.
        let links = (0..40)
            .map(|index| {
                format!(r#"<li><a href="/{index}">Directory entry number {index}</a></li>"#)
            })
            .collect::<String>();
        let html = format!("<!doctype html><html><body><ul>{links}</ul></body></html>");

        let text = html_to_text(&html);

        assert!(text.contains("Directory entry number 7"));
    }

    #[test]
    fn html_to_text_leaves_plain_text_untouched() {
        let markdown =
            "# Notes\nThe quick brown fox jumps over the lazy dog, repeatedly and with enthusiasm.";
        assert_eq!(
            html_to_text(markdown),
            "# Notes The quick brown fox jumps over the lazy dog, repeatedly and with enthusiasm."
        );
    }

    #[test]
    fn web_page_extraction_keeps_relevant_article_text_after_large_navigation() {
        let navigation = (0..250)
            .map(|index| {
                format!(r#"<li><a href="/{index}">Betting navigation entry {index}</a></li>"#)
            })
            .collect::<String>();
        let html = format!(
            r#"<!doctype html><html><body>
            <nav><ul>{navigation}</ul></nav>
            <main><h1>Wimbledon final odds</h1>
            <p>The men's final is scheduled for Sunday at Centre Court.</p>
            <table><tr><td>Jannik Sinner</td><td>-376</td></tr><tr><td>Alexander Zverev</td><td>+335</td></tr></table>
            <p>These prices were observed on July 12 and may change.</p></main>
            <p>Sinner enters as the market favorite after a strong tournament, while Zverev remains the underdog for the championship match.</p>
            </body></html>"#
        );

        let extraction = extract_web_page(&html, Some("Wimbledon final betting odds"), 12_000);

        assert!(extraction.text.contains("Jannik Sinner -376"));
        assert!(extraction.text.contains("Alexander Zverev +335"));
        assert!(!extraction.text.contains("Betting navigation entry"));
        assert_eq!(extraction.strategy, "main_content");
    }

    #[test]
    fn web_page_extraction_reads_json_ld_from_a_javascript_shell() {
        let html = r#"<!doctype html><html><head>
            <script type="application/ld+json">
            {"@type":"SportsEvent","name":"Wimbledon men's final","headline":"Wimbledon &ldquo;final&rdquo;","description":"Jannik Sinner -376; Alexander Zverev +335","offers":{"price":"-376"}}
            </script></head><body><div id="app">Please enable JavaScript.</div></body></html>"#;

        let extraction = extract_web_page(html, Some("Wimbledon final odds"), 12_000);

        assert_eq!(extraction.strategy, "main_content+structured_json");
        assert!(extraction.structured_data_items >= 2);
        assert!(extraction.text.contains("Jannik Sinner -376"));
        assert!(extraction.text.contains("Wimbledon “final”"));
        assert!(extraction.likely_javascript_shell);
    }

    #[test]
    fn web_page_extraction_does_not_append_tracking_data_to_healthy_articles() {
        let html = r#"<!doctype html><html><body><main>
            <h1>World Cup semifinals bracket</h1>
            <p>Forty-eight teams began the 2026 FIFA World Cup.</p>
            <p>Now only four remain: France, Spain, England and defending champion Argentina.</p>
            <p>The semifinal bracket is set after the quarterfinal round, with both matches scheduled this week.</p>
            <p>Supporters can follow the complete match schedule and results throughout the tournament.</p>
            </main><script type="application/json">
            {"contentMeta":{"adMeta":{"site_attribute":"wiki_topics=Argentina;England;Spain;France;2026_FIFA_World_Cup"},"contentSummaries":{"summary":"Forty-eight teams began the 2026 FIFA World Cup. Only four remain."}}}
            </script></body></html>"#;

        let extraction = extract_web_page(
            html,
            Some("2026 FIFA World Cup semifinalists France Spain England Argentina"),
            12_000,
        );

        assert_eq!(extraction.strategy, "main_content");
        assert!(extraction.text.contains("Now only four remain"));
        assert!(!extraction.text.contains("Structured page data"));
        assert!(!extraction.text.contains("site_attribute"));
    }

    #[test]
    fn extracts_pptx_slide_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.pptx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("ppt/slides/slide2.xml", options).unwrap();
        zip.write_all(
            br#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Second slide</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        )
        .unwrap();
        zip.start_file("ppt/slides/slide1.xml", options).unwrap();
        zip.write_all(
            br#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>First slide</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let text = extract_pptx_text(&path.to_string_lossy()).unwrap();

        assert!(text.contains("[slide 1]\nFirst slide"));
        assert!(text.contains("[slide 2]\nSecond slide"));
        assert!(text.find("[slide 1]").unwrap() < text.find("[slide 2]").unwrap());
    }

    #[test]
    fn extracts_spreadsheet_cells_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "Name").unwrap();
        sheet.write_string(0, 1, "Amount").unwrap();
        sheet.write_string(1, 0, "Revenue").unwrap();
        sheet.write_number(1, 1, 125.5).unwrap();
        workbook.save(&path).unwrap();

        let text = extract_spreadsheet_text(&path.to_string_lossy()).unwrap();

        assert!(text.contains("[sheet Sheet1]"));
        assert!(text.contains("Name | Amount"));
        assert!(text.contains("Revenue | 125.5"));
    }
}
