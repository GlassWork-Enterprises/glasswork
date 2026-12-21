//! The plain-text PDF writer behind `pdf_export`'s `create_text_pdf` action.
//!
//! This is deliberately the smallest honest PDF producer: one base-14
//! Helvetica face, no bold, no tables, no images. Its one hard rule is that a
//! character is either encoded or reported by name — it is never dropped in
//! silence. Rich authoring is the job of the GlassPDF compose track, not of
//! this file.

use std::collections::BTreeMap;
use std::path::Path;

const LINES_PER_PAGE: usize = 42;
const WRAP_COLUMNS: usize = 88;

pub(crate) fn create_text_pdf(
    path: &Path,
    title: &str,
    text: &str,
) -> Result<serde_json::Value, String> {
    // Encode everything before touching the filesystem so an unmappable
    // glyph never leaves a partial file behind.
    let title = encode_win_ansi(title)?;
    let lines = text
        .lines()
        .flat_map(wrap_line)
        .map(|line| encode_win_ansi(&line))
        .collect::<Result<Vec<String>, String>>()?;
    let pages = lines
        .chunks(LINES_PER_PAGE)
        .map(|chunk| chunk.to_vec())
        .collect::<Vec<_>>();
    let pages = if pages.is_empty() {
        vec![vec![String::new()]]
    } else {
        pages
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create dir: {error}"))?;
    }
    let bytes = build_pdf(&title, &pages);
    std::fs::write(path, bytes).map_err(|error| format!("Could not write PDF: {error}"))?;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "pageCount": pages.len(),
        "fileSize": std::fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0),
        // The model reads this instead of inferring richness from silence.
        "format": "plain_text",
        "capabilities": {
            "font": "Helvetica",
            "encoding": "WinAnsiEncoding",
            "bold": false,
            "italic": false,
            "tables": false,
            "images": false,
        },
    }))
}

/// `pages` holds pre-encoded, pre-escaped PDF literal-string bodies.
fn build_pdf(title: &str, pages: &[Vec<String>]) -> Vec<u8> {
    let page_count = pages.len();
    let font_obj = 3usize;
    let first_page_obj = 4usize;
    let mut objects: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    objects.insert(1, br#"<< /Type /Catalog /Pages 2 0 R >>"#.to_vec());
    let kids = (0..page_count)
        .map(|index| format!("{} 0 R", first_page_obj + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    objects.insert(
        2,
        format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>").into_bytes(),
    );
    objects.insert(
        font_obj,
        br#"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"#
            .to_vec(),
    );
    for (index, lines) in pages.iter().enumerate() {
        let page_obj = first_page_obj + index * 2;
        let content_obj = page_obj + 1;
        objects.insert(
            page_obj,
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 {font_obj} 0 R >> >> /Contents {content_obj} 0 R >>").into_bytes(),
        );
        let mut stream = String::from("BT /F1 12 Tf 72 740 Td 16 TL ");
        stream.push_str(&format!("({title}) Tj T* "));
        for line in lines {
            stream.push_str(&format!("({line}) Tj T* "));
        }
        stream.push_str("ET");
        objects.insert(
            content_obj,
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                stream.len(),
                stream
            )
            .into_bytes(),
        );
    }

    let mut bytes = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = BTreeMap::new();
    for (id, body) in &objects {
        offsets.insert(*id, bytes.len());
        bytes.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref_start = bytes.len();
    let max_obj = *objects.keys().max().unwrap_or(&0);
    bytes.extend_from_slice(format!("xref\n0 {}\n", max_obj + 1).as_bytes());
    bytes.extend_from_slice(b"0000000000 65535 f \n");
    for id in 1..=max_obj {
        let offset = offsets.get(&id).copied().unwrap_or(0);
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n",
            max_obj + 1
        )
        .as_bytes(),
    );
    bytes
}

fn wrap_line(line: &str) -> Vec<String> {
    if line.chars().count() <= WRAP_COLUMNS {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        if current.chars().count() + word.chars().count() + 1 > WRAP_COLUMNS && !current.is_empty()
        {
            out.push(current);
            current = String::new();
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Encode a line as a PDF literal string body in WinAnsiEncoding.
///
/// Printable ASCII is emitted directly (with the three literal-string
/// escapes); every other encodable character becomes a `\ooo` octal escape so
/// the surrounding stream stays ASCII. Characters WinAnsi cannot carry are
/// returned as an error that names each one, because a business document
/// missing its pound signs and em dashes is corrupt, not "close enough".
fn encode_win_ansi(value: &str) -> Result<String, String> {
    let mut out = String::with_capacity(value.len());
    let mut unmappable = Vec::new();
    for ch in value.chars() {
        match win_ansi_byte(ch) {
            Some(b'\\') => out.push_str("\\\\"),
            Some(b'(') => out.push_str("\\("),
            Some(b')') => out.push_str("\\)"),
            Some(byte @ 0x20..=0x7e) => out.push(byte as char),
            Some(byte) => out.push_str(&format!("\\{byte:03o}")),
            None => {
                if !unmappable.contains(&ch) {
                    unmappable.push(ch);
                }
            }
        }
    }
    if unmappable.is_empty() {
        return Ok(out);
    }
    let listed = unmappable
        .iter()
        .map(|ch| format!("{ch:?} (U+{:04X})", *ch as u32))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "create_text_pdf cannot encode {} character(s) in its Helvetica/WinAnsi font: {listed}. \
         Replace them with ASCII or Latin-1 equivalents, or use a richer PDF path.",
        unmappable.len()
    ))
}

/// The WinAnsiEncoding (CP1252) code for a character, if it has one.
fn win_ansi_byte(ch: char) -> Option<u8> {
    match ch {
        '\t' => Some(b' '),
        '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{ff}' => Some(ch as u8),
        '\u{20ac}' => Some(0x80),
        '\u{201a}' => Some(0x82),
        '\u{0192}' => Some(0x83),
        '\u{201e}' => Some(0x84),
        '\u{2026}' => Some(0x85),
        '\u{2020}' => Some(0x86),
        '\u{2021}' => Some(0x87),
        '\u{02c6}' => Some(0x88),
        '\u{2030}' => Some(0x89),
        '\u{0160}' => Some(0x8a),
        '\u{2039}' => Some(0x8b),
        '\u{0152}' => Some(0x8c),
        '\u{017d}' => Some(0x8e),
        '\u{2018}' => Some(0x91),
        '\u{2019}' => Some(0x92),
        '\u{201c}' => Some(0x93),
        '\u{201d}' => Some(0x94),
        '\u{2022}' => Some(0x95),
        '\u{2013}' => Some(0x96),
        '\u{2014}' => Some(0x97),
        '\u{02dc}' => Some(0x98),
        '\u{2122}' => Some(0x99),
        '\u{0161}' => Some(0x9a),
        '\u{203a}' => Some(0x9b),
        '\u{0153}' => Some(0x9c),
        '\u{017e}' => Some(0x9e),
        '\u{0178}' => Some(0x9f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three guard-fails-red tests below were written before the WinAnsi
    /// transcoding existed and watched go red against the ASCII-only writer.
    /// They pin the C0 contract of the GlassPDF authoring plan: a character
    /// is either encoded or reported by name — never silently dropped.

    #[test]
    fn win_ansi_characters_are_encoded_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("glyphs.pdf");
        create_text_pdf(
            &path,
            "Glyphs",
            "\u{a3} \u{2014} \u{e9} \u{201c}q\u{201d} \u{20ac}",
        )
        .unwrap();
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        assert!(
            text.contains("/WinAnsiEncoding"),
            "font must declare WinAnsi"
        );
        assert!(text.contains("\\243"), "pound sign must be encoded: {text}");
        assert!(text.contains("\\227"), "em dash must be encoded");
        assert!(text.contains("\\351"), "e-acute must be encoded");
        assert!(text.contains("\\223q\\224"), "curly quotes must be encoded");
        assert!(text.contains("\\200"), "euro sign must be encoded");
    }

    #[test]
    fn unmappable_characters_fail_loudly_naming_each_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cjk.pdf");
        let error = create_text_pdf(&path, "Title", "漢字 and 😀").unwrap_err();
        for glyph in ['漢', '字', '😀'] {
            assert!(error.contains(glyph), "error must name {glyph:?}: {error}");
        }
        assert!(!path.exists(), "no partial file may be written on failure");
    }

    #[test]
    fn create_text_pdf_reports_its_own_ceiling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memo.pdf");
        let result = create_text_pdf(&path, "Memo", "hello").unwrap();
        assert_eq!(result["format"], "plain_text");
        let capabilities = &result["capabilities"];
        assert_eq!(capabilities["bold"], false);
        assert_eq!(capabilities["tables"], false);
        assert_eq!(capabilities["images"], false);
        assert_eq!(capabilities["encoding"], "WinAnsiEncoding");
    }

    #[test]
    fn encoded_glyphs_round_trip_through_pdfium_extraction() {
        // Deliberately NOT through `parse_pdf_document_sync`: that falls back
        // to pdftotext when GlassPDF cannot read the file. The fallback
        // transliterates — it returned "Fee: £1.00 - café" for an em dash —
        // so a test routed through it measures whichever backend served.
        // This asserts against PDFium alone, or skips.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roundtrip.pdf");
        let body = "Fee: \u{a3}1.00 \u{2014} caf\u{e9}";
        create_text_pdf(&path, "Round trip", body).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let document = match crate::glass_pdf::PdfDocument::open(bytes) {
            Ok(document) => document,
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping PDFium round trip: {error}");
                return;
            }
            Err(error) => panic!("Could not open the generated PDF: {error}"),
        };
        let extracted = document.plain_text().expect("a text page");
        let extracted = extracted.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(extracted.contains(body), "extracted: {extracted:?}");
    }
}
