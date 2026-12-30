//! Host-owned DOCX browser-layout export. GlassDocx supplies retained bytes
//! and browser layout; the shared isolated Chromium prints, GlassPDF reads
//! the result back, and the host publishes a new sibling only after checks.
use crate::commands::glass_docx::DocxFileRevision;
use crate::glass_pdf::PdfDocument;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

const MAX_HTML_BYTES: usize = 64 * 1024 * 1024;
const MAX_PAGES: usize = 512;
const MAX_EXPECTED_TEXT_BYTES: usize = 4 * 1024 * 1024;
const CSP: &str = "default-src 'none'; img-src data:; font-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

#[derive(Debug, Deserialize)]
pub struct DocxPdfRequest {
    pub path: String,
    pub expected_revision: DocxFileRevision,
    pub html: String,
    pub pages: Vec<DocxPdfPage>,
    pub expected_text: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct DocxPdfPage {
    pub width_points: f64,
    pub height_points: f64,
}

#[derive(Debug, Serialize)]
pub struct DocxPdfExport {
    pub path: String,
    pub source_path: String,
    pub page_count: usize,
    pub warnings: Vec<String>,
    pub fidelity: &'static str,
}

pub fn export(request: DocxPdfRequest) -> Result<DocxPdfExport, String> {
    export_with(request, crate::headless::print_to_pdf)
}

fn export_with(
    request: DocxPdfRequest,
    print: impl FnOnce(String) -> Result<Vec<u8>, crate::headless::HeadlessError>,
) -> Result<DocxPdfExport, String> {
    let source = Path::new(&request.path);
    if !source
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx") || ext.eq_ignore_ascii_case("docm"))
    {
        return Err("PDF export requires a DOCX or DOCM file.".into());
    }
    check_source(source, &request.expected_revision)?;
    let html = print_document(&request)?;
    #[cfg(feature = "eval-runner")]
    crate::desktop_eval::checkpoint(
        "docx_pdf_prepared",
        source,
        serde_json::json!({"html":html}),
    );
    let bytes =
        print(html).map_err(|error| format!("PDF export failed: {error}. Nothing was written."))?;
    let count = verify(&bytes, &request.pages, &request.expected_text)?;
    // A slow print must not publish a result under a source that changed
    // while it ran. The receipt always names the file we actually printed.
    check_source(source, &request.expected_revision)?;
    let (output, ()) = crate::storage::artifact_versions::publish_artifact_with_validation(
        &source.with_extension("pdf"),
        crate::storage::artifact_versions::ArtifactPublication::NewVersion,
        None,
        |staging| std::fs::write(staging, &bytes).map_err(|error| error.to_string()),
        |_| check_source(source, &request.expected_revision),
    )?;
    Ok(DocxPdfExport {
        path: output.to_string_lossy().into_owned(),
        source_path: request.path,
        page_count: count,
        warnings: vec![
            "Exports final text using GlassDocx browser layout; Word pagination, unsupported content and section layout may differ.".into(),
            "Long sections are paginated for printing; headers and footers are not repeated on added pages.".into(),
        ],
        fidelity: "glassdocx_browser_layout",
    })
}

fn check_source(path: &Path, expected: &DocxFileRevision) -> Result<(), String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("Could not read DOCX source: {error}"))?;
    if bytes.len() as u64 != expected.byte_size
        || format!("{:x}", Sha256::digest(&bytes)) != expected.content_hash
    {
        return Err("The DOCX changed before PDF export completed. Reload it and try again; nothing was written.".into());
    }
    Ok(())
}

fn print_document(request: &DocxPdfRequest) -> Result<String, String> {
    if request.html.is_empty() || request.html.len() > MAX_HTML_BYTES {
        return Err("PDF export needs a nonempty preview of at most 64 MB.".into());
    }
    if request.pages.is_empty()
        || request.pages.len() > MAX_PAGES
        || request.pages.iter().any(|page| {
            [page.width_points, page.height_points]
                .iter()
                .any(|value| !value.is_finite() || *value <= 0.0 || *value > 14400.0)
        })
    {
        return Err("PDF export has an invalid page count or paper size.".into());
    }
    if request.expected_text.len() > 100_000
        || request.expected_text.iter().map(String::len).sum::<usize>() > MAX_EXPECTED_TEXT_BYTES
    {
        return Err("The document exceeds the PDF export text limit.".into());
    }
    // The CSP is present BEFORE loading any caller content, not injected
    // by the later asset preflight. The small element refusal also prevents
    // meta refresh/navigation and active embeds, which a print never needs.
    let active = regex::Regex::new(
        r"(?i)<\s*(?:script|meta|base|iframe|object|embed|link|form|input|button|audio|video)\b",
    )
    .expect("fixed export tag pattern");
    if active.is_match(&request.html) {
        return Err(
            "The PDF preview contains unsupported active content; nothing was written.".into(),
        );
    }
    Ok(format!("<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\"></head><body>{}</body></html>", request.html))
}

fn normalized(text: &str) -> String {
    // Chromium's selectable layer may store the standard typographic
    // ligatures as one scalar. Treat those as their letters, without the
    // broader numeric/symbol changes a blanket compatibility fold makes.
    let mut output = String::new();
    for ch in text
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '\u{00ad}')
    {
        match ch {
            'ﬀ' => output.push_str("ff"),
            'ﬁ' => output.push_str("fi"),
            'ﬂ' => output.push_str("fl"),
            'ﬃ' => output.push_str("ffi"),
            'ﬄ' => output.push_str("ffl"),
            'ﬅ' | 'ﬆ' => output.push_str("st"),
            _ => output.push(ch),
        }
    }
    output
}

fn verify(bytes: &[u8], sizes: &[DocxPdfPage], expected: &[String]) -> Result<usize, String> {
    let document = PdfDocument::open(bytes.to_vec()).map_err(|error| {
        format!("The printed PDF could not be opened: {error}; nothing was written.")
    })?;
    let pages = document.pages().map_err(|error| error.to_string())?;
    if pages.len() < sizes.len() || pages.len() > MAX_PAGES {
        return Err(format!(
            "The printed PDF has {} pages for {} document sections; nothing was written.",
            pages.len(),
            sizes.len()
        ));
    }
    let mut text = String::new();
    for page in &pages {
        if !sizes.iter().any(|size| {
            (f64::from(page.width_points) - size.width_points).abs() <= 0.75
                && (f64::from(page.height_points) - size.height_points).abs() <= 0.75
        }) {
            return Err(format!(
                "Printed page {} does not match the document's paper size; nothing was written.",
                page.page_number
            ));
        }
        text.push_str(
            &document
                .text_layer(page.page_number)
                .map_err(|error| error.to_string())?
                .text,
        );
    }
    verify_text(&text, expected)?;
    Ok(pages.len())
}

fn verify_text(actual: &str, expected: &[String]) -> Result<(), String> {
    // PDFium returns U+0002 for a line-final hyphen in a wrapped
    // identifier. Restore that one character before comparing entire blocks.
    let mut actual = normalized(actual).replace('\u{2}', "-");
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for block in expected {
        let probe = normalized(block);
        if !probe.is_empty() {
            *counts.entry(probe).or_default() += 1;
        }
    }
    // Claim longer blocks first. A short cell such as "Total" must not
    // borrow the same occurrence as a different "Total due" paragraph.
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(probe, _)| std::cmp::Reverse(probe.len()));
    for (probe, expected_count) in counts {
        if actual.matches(&probe).count() < expected_count {
            return Err("Rendered text could not be verified in the printed PDF. Check unsupported fonts or layout; nothing was written.".into());
        }
        actual = actual.replacen(&probe, "\0", expected_count);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(html: &str) -> DocxPdfRequest {
        DocxPdfRequest {
            path: "test.docx".into(),
            expected_revision: DocxFileRevision {
                byte_size: 0,
                modified_millis: 0,
                content_hash: String::new(),
            },
            html: html.into(),
            pages: vec![DocxPdfPage {
                width_points: 612.0,
                height_points: 792.0,
            }],
            expected_text: vec!["Safe text".into()],
        }
    }

    #[test]
    fn policy_precedes_untrusted_content_and_active_tags_are_refused() {
        let html = print_document(&request("<style>p{color:red}</style><p>Safe text</p>")).unwrap();
        assert!(html.find("Content-Security-Policy").unwrap() < html.find("<style>").unwrap());
        for tag in [
            "<script>alert(1)</script>",
            "<META http-equiv=refresh content='0;https://example.com'>",
            "<svg><script href='data:text/javascript,1'/></svg>",
            "<iframe srcdoc='x'>",
        ] {
            assert!(print_document(&request(tag))
                .unwrap_err()
                .contains("active content"));
        }
    }

    #[test]
    fn bounds_and_source_revision_are_checked_before_printing() {
        let mut req = request("<p>Safe text</p>");
        req.pages[0].height_points = f64::NAN;
        assert!(print_document(&req).is_err());
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("report.docx");
        std::fs::write(&file, b"changed").unwrap();
        req.path = file.to_string_lossy().into_owned();
        let error =
            export_with(req, |_| panic!("stale source must not reach the browser")).unwrap_err();
        assert!(error.contains("changed"));
        assert!(!file.with_extension("pdf").exists());
    }

    #[test]
    fn pdfium_wrap_hyphens_preserve_the_authored_character() {
        let expected = vec!["src-tauri".to_owned()];
        assert!(verify_text("src\u{2}tauri", &expected).is_ok());
        assert!(verify_text("srctauri", &expected).is_err());
    }

    #[test]
    fn text_checks_ignore_only_spacing_and_soft_hyphens() {
        assert_eq!(normalized("Full\ntext \u{00ad}1"), "Fulltext1");
        assert_eq!(normalized("ﬁgure oﬃce"), "figureoffice");
        assert_ne!(normalized("Total 10"), normalized("Total 11"));
    }

    #[test]
    fn distinct_blocks_cannot_reuse_the_same_printed_text() {
        let expected = vec!["Total".into(), "Total due".into()];
        assert!(verify_text("Total due", &expected).is_err());
        assert!(verify_text("Total due\nTotal", &expected).is_ok());
    }

    #[test]
    fn repeated_text_requires_every_occurrence_but_table_order_can_differ() {
        let expected = vec![
            "Repeated paragraph".into(),
            "Repeated paragraph".into(),
            "Other cell".into(),
        ];
        assert!(verify_text("Repeated paragraph Other cell", &expected).is_err());
        assert!(verify_text(
            "Other cell Repeated paragraph Repeated paragraph",
            &expected
        )
        .is_ok());
    }
}
