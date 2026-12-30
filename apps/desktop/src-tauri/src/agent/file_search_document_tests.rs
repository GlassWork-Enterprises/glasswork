//! File search inside Word, Excel, PowerPoint and PDF files, over files
//! generated in temporary folders.

use super::file_search::search;
use crate::document_extract::{create_text_pdf, is_cached_for_search};
use crate::security::sandbox::SandboxedFs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const PHRASE: &str = "Kestrel covenant";

fn run(root: &Path, pattern: &str) -> String {
    search(&SandboxedFs::unrestricted(), root, pattern, None, None)
        .expect("search succeeds")
        .render(true)
}

fn write_zip(path: &Path, parts: &[(&str, String)]) {
    let mut archive = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in parts {
        archive.start_file(*name, options).unwrap();
        archive.write_all(body.as_bytes()).unwrap();
    }
    archive.finish().unwrap();
}

fn write_docx(path: &Path, paragraphs: &[String]) {
    let body: String = paragraphs
        .iter()
        .map(|text| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"))
        .collect();
    write_zip(
        path,
        &[(
            "word/document.xml",
            format!("<w:document><w:body>{body}</w:body></w:document>"),
        )],
    );
}

/// A deck whose slides were reordered: part file names run backwards.
fn write_pptx(path: &Path, slides: &[String]) {
    let count = slides.len();
    let list: String = (1..=count)
        .map(|n| format!(r#"<p:sldId id="{}" r:id="rId{n}"/>"#, 255 + n))
        .collect();
    let relationships: String = (1..=count)
        .map(|n| {
            format!(
                r#"<Relationship Id="rId{n}" Type="slide" Target="slides/slide{}.xml"/>"#,
                count + 1 - n
            )
        })
        .collect();
    let names: Vec<String> = (1..=count)
        .map(|n| format!("ppt/slides/slide{}.xml", count + 1 - n))
        .collect();
    let mut parts = vec![
        (
            "ppt/presentation.xml",
            format!("<p:presentation><p:sldIdLst>{list}</p:sldIdLst></p:presentation>"),
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            format!("<Relationships>{relationships}</Relationships>"),
        ),
    ];
    parts.extend(names.iter().zip(slides).map(|(name, text)| {
        (
            name.as_str(),
            format!(
                "<p:sld><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:sld>"
            ),
        )
    }));
    write_zip(path, &parts);
}

/// Rows start at `first_row` (from 1), so the used range does not start at
/// the top of the sheet.
fn write_xlsx(path: &Path, first_row: u32, rows: &[String]) {
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Debt").unwrap();
    for (index, text) in rows.iter().enumerate() {
        sheet
            .write_string(first_row - 1 + index as u32, 1, text)
            .unwrap();
    }
    workbook.save(path).unwrap();
}

/// One page holding only a drawn box, as a scan holds only an image.
fn write_scanned_pdf(path: &Path) {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        "<< /Length 16 >>\nstream\n0 0 100 100 re f\nendstream".to_string(),
    ];
    let mut bytes = "%PDF-1.4\n".to_string();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.push_str(&format!("{} 0 obj\n{body}\nendobj\n", index + 1));
    }
    let xref = bytes.len();
    bytes.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.push_str(&format!("{offset:010} 00000 n \n"));
    }
    bytes.push_str(&format!(
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    std::fs::write(path, bytes).unwrap();
}

/// Whether PDFium is available; a machine without it skips the PDF checks.
fn pdfium_available(path: &Path) -> bool {
    crate::glass_pdf::pdfium_or_skip(crate::glass_pdf::open_file(path), "PDF search").is_some()
}

fn filler(count: usize, last: &str) -> Vec<String> {
    let mut lines: Vec<String> = (1..count).map(|n| format!("Filler line {n}")).collect();
    lines.push(last.to_string());
    lines
}

#[test]
fn a_phrase_is_found_in_each_document_type_with_its_place() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let phrase = format!("The {PHRASE} applies");
    write_docx(&root.join("memo.docx"), &filler(3, &phrase));
    write_xlsx(&root.join("model.xlsx"), 4, &filler(3, &phrase));
    // Calamine reads the package, not the content type, so a renamed XLSX
    // stands in for a macro workbook.
    write_xlsx(&root.join("macros.xlsm"), 1, std::slice::from_ref(&phrase));
    write_pptx(&root.join("deck.pptx"), &filler(3, &phrase));
    create_text_pdf(
        &root.join("letter.pdf"),
        "Letter",
        &filler(120, &phrase).join("\n"),
    )
    .unwrap();

    let output = run(root, PHRASE);
    for place in [
        "memo.docx [paragraph 3]: The Kestrel covenant applies",
        "model.xlsx [sheet Debt, row 6]: The Kestrel covenant applies",
        "macros.xlsm [sheet Debt, row 1]: The Kestrel covenant applies",
        "deck.pptx [slide 3]: The Kestrel covenant applies",
    ] {
        assert!(output.contains(place), "{place} missing from {output}");
    }
    if pdfium_available(&root.join("letter.pdf")) {
        let page = crate::glass_pdf::open_file(&root.join("letter.pdf"))
            .unwrap()
            .page_count();
        assert!(page > 1, "the phrase must sit past page 1");
        let place = format!("letter.pdf [page {page}]: ");
        assert!(output.contains(&place), "{place} missing from {output}");
        assert!(!output.contains("not searched"), "{output}");
    }
}

/// Header text names its part; a text box Word saved twice matches once,
/// and paragraph numbers count both copies as GlassDocx does.
#[test]
fn word_places_name_parts_and_skip_the_fallback_copy() {
    let directory = tempfile::tempdir().unwrap();
    let boxed = |text: &str| {
        format!("<w:txbxContent><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:txbxContent>")
    };
    write_zip(
        &directory.path().join("boxes.docx"),
        &[
            (
                "word/document.xml",
                format!(
                    "<w:document><w:body><w:p/><w:p><w:r><mc:AlternateContent><mc:Choice>{}\
                     </mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent></w:r></w:p>\
                     <w:p><w:r><w:t>{PHRASE} after</w:t></w:r></w:p></w:body></w:document>",
                    boxed(&format!("{PHRASE} boxed")),
                    boxed(&format!("{PHRASE} boxed")),
                ),
            ),
            (
                "word/header1.xml",
                format!("<w:hdr><w:p><w:r><w:t>{PHRASE} header</w:t></w:r></w:p></w:hdr>"),
            ),
        ],
    );
    let output = run(directory.path(), PHRASE);
    assert_eq!(output.matches("boxed").count(), 1, "{output}");
    assert!(
        output.contains("[paragraph 2]: Kestrel covenant boxed"),
        "{output}"
    );
    assert!(
        output.contains("[paragraph 5]: Kestrel covenant after"),
        "{output}"
    );
    assert!(
        output.contains("[header1, paragraph 1]: Kestrel covenant header"),
        "{output}"
    );
}

#[test]
fn a_phrase_that_wraps_across_two_pdf_lines_is_found_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("wrapped.pdf");
    create_text_pdf(&path, "Letter", "under the Kestrel\ncovenant the lender").unwrap();
    if !pdfium_available(&path) {
        return;
    }
    let output = run(directory.path(), PHRASE);
    assert_eq!(
        output.matches("wrapped.pdf [page 1]").count(),
        1,
        "{output}"
    );
}

#[test]
fn a_scanned_pdf_is_reported_and_never_read_by_ocr() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scan.pdf");
    write_scanned_pdf(&path);
    if !pdfium_available(&path) {
        return;
    }
    // The second search answers from the cache.
    for _ in 0..2 {
        let output = run(directory.path(), PHRASE);
        assert!(output.starts_with("No matches found in the files searched."));
        assert!(output.contains("files: 1 scanned PDF."), "{output}");
        assert!(output.contains("scan.pdf"), "{output}");
    }
}

#[test]
fn an_oversized_document_is_reported() {
    let directory = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(directory.path().join("huge.docx")).unwrap();
    file.set_len(32 * 1024 * 1024 + 1).unwrap();
    let output = run(directory.path(), PHRASE);
    assert!(output.contains("files: 1 too large."), "{output}");
    assert!(output.contains("huge.docx"), "{output}");
}

#[test]
fn a_cut_short_spreadsheet_is_reported() {
    let directory = tempfile::tempdir().unwrap();
    write_xlsx(
        &directory.path().join("ledger.xlsx"),
        1,
        &filler(2_005, PHRASE),
    );
    let output = run(directory.path(), PHRASE);
    assert!(
        output.starts_with("No matches found in the files searched."),
        "{output}"
    );
    assert!(
        output.contains("ledger.xlsx (sheet Debt: first 2000 of 2005 rows)]"),
        "{output}"
    );
    // With a match in the rows it did read, the cut is still disclosed.
    let found = run(directory.path(), "Filler line 7$");
    assert!(found.contains("row 7]: "), "{found}");
    assert!(found.contains("only partly searched"), "{found}");
}

#[test]
fn utf16_text_with_a_byte_order_mark_is_decoded() {
    let directory = tempfile::tempdir().unwrap();
    let encode = |little: bool| -> Vec<u8> {
        format!("\u{feff}first\r\n{PHRASE}\r\n")
            .encode_utf16()
            .flat_map(|unit| {
                if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect()
    };
    std::fs::write(directory.path().join("le.txt"), encode(true)).unwrap();
    std::fs::write(directory.path().join("be.txt"), encode(false)).unwrap();
    let output = run(directory.path(), PHRASE);
    assert!(output.contains("le.txt:2:Kestrel covenant"), "{output}");
    assert!(output.contains("be.txt:2:Kestrel covenant"), "{output}");
}

/// A blocked document is not opened, matched, counted or cached; the one
/// beside it is.
#[test]
fn a_blocked_document_never_reaches_results_counts_or_the_cache() {
    // The protected folder must sit in the home the sandbox resolves to.
    let directory = tempfile::tempdir().unwrap();
    let protected = directory.path().canonicalize().unwrap().join(".ssh");
    std::fs::create_dir(&protected).unwrap();
    let blocked = protected.join("vault.docx");
    let open = directory.path().canonicalize().unwrap().join("open.docx");
    write_docx(&blocked, &[PHRASE.to_string()]);
    write_docx(&open, &[PHRASE.to_string()]);
    let sandbox =
        crate::security::sandbox::FileSandbox::with_home(directory.path().canonicalize().unwrap());
    let fs = SandboxedFs::new(Arc::new(parking_lot::Mutex::new(sandbox)), None);
    assert!(!fs.may_read(&blocked) && fs.may_read(&open));

    for pattern in [PHRASE, "absent"] {
        let output = search(&fs, protected.parent().unwrap(), pattern, None, None)
            .unwrap()
            .render(true);
        assert!(!output.contains("vault"), "{output}");
        assert!(!output.contains("not searched: "), "{output}");
    }
    assert!(is_cached_for_search(&open));
    assert!(!is_cached_for_search(&blocked));
}

/// A cached match must still pass the current sandbox's path check.
#[test]
fn a_later_sandbox_cannot_read_previous_search_results() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let protected = root.join(".ssh");
    std::fs::create_dir(&protected).unwrap();
    let doc = protected.join("prior.docx");
    write_docx(&doc, &[PHRASE.to_string()]);
    std::fs::write(protected.join("prior.txt"), PHRASE).unwrap();

    let first = run(&root, PHRASE);
    assert!(
        first.contains("prior.txt") && first.contains("prior.docx"),
        "{first}"
    );
    assert!(is_cached_for_search(&doc));

    let sandbox = crate::security::sandbox::FileSandbox::with_home(root.clone());
    let restricted = SandboxedFs::new(Arc::new(parking_lot::Mutex::new(sandbox)), None);
    let next = search(&restricted, &root, PHRASE, None, None)
        .unwrap()
        .render(true);
    assert!(!next.contains(PHRASE) && !next.contains("prior."), "{next}");
}

/// Same path, size and modified time answers from memory; a new modified
/// time reads the file again.
#[test]
fn a_repeated_search_reads_the_cache_until_the_file_changes() {
    let directory = tempfile::tempdir().unwrap();
    let path: PathBuf = directory.path().join("memo.docx");
    write_docx(&path, &[PHRASE.to_string()]);
    assert!(run(directory.path(), PHRASE).contains("memo.docx [paragraph 1]"));

    let metadata = std::fs::metadata(&path).unwrap();
    let modified = metadata.modified().unwrap();
    std::fs::write(&path, vec![0u8; metadata.len() as usize]).unwrap();
    let set_modified = |time| {
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    set_modified(modified);
    assert!(run(directory.path(), PHRASE).contains("memo.docx [paragraph 1]"));

    set_modified(modified + std::time::Duration::from_secs(2));
    let output = run(directory.path(), PHRASE);
    assert!(output.contains("files: 1 unreadable."), "{output}");
}

/// The cap holds across documents, and matches in plain text fill it before
/// any document is opened.
#[test]
fn the_match_cap_is_kept_and_plain_text_goes_first() {
    let directory = tempfile::tempdir().unwrap();
    let document = directory.path().join("a.docx");
    write_docx(&document, &vec![PHRASE.to_string(); 60]);
    let output = run(directory.path(), PHRASE);
    assert_eq!(output.matches("a.docx [").count(), 50, "{output}");
    assert!(output.contains("[showing first 50 matches"), "{output}");

    let second = tempfile::tempdir().unwrap();
    let unopened = second.path().join("a.docx");
    write_docx(&unopened, &[PHRASE.to_string()]);
    std::fs::write(
        second.path().join("z.txt"),
        format!("{PHRASE}\n").repeat(60),
    )
    .unwrap();
    let output = run(second.path(), PHRASE);
    assert_eq!(output.matches("z.txt:").count(), 50, "{output}");
    assert!(!is_cached_for_search(&unopened));
}

#[test]
fn a_stopped_run_ends_the_search_and_caches_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("memo.docx");
    write_docx(&path, &[PHRASE.to_string()]);
    let stop = Arc::new(AtomicBool::new(true));
    let error = search(
        &SandboxedFs::unrestricted(),
        directory.path(),
        PHRASE,
        None,
        Some(&stop),
    )
    .expect_err("a stopped search has no result");
    assert_eq!(error, super::file_search::STOPPED);
    assert!(!is_cached_for_search(&path));
}

/// Times a first and a second search over 500 generated documents. Run with
/// `cargo test --release --lib search_time_over_500 -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn search_time_over_500_mixed_documents() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let sentence = "The borrower shall deliver audited accounts within ninety days of year end";
    let lines = |count: usize, seed: usize| -> Vec<String> {
        (0..count)
            .map(|n| format!("{sentence} {seed}.{n}"))
            .collect()
    };
    for n in 0..100 {
        write_docx(&root.join(format!("{n}.docx")), &lines(200, n));
        write_xlsx(&root.join(format!("{n}.xlsx")), 1, &lines(1_000, n));
        write_xlsx(&root.join(format!("{n}.xlsm")), 1, &lines(1_000, n));
        write_pptx(&root.join(format!("{n}.pptx")), &lines(20, n));
        create_text_pdf(
            &root.join(format!("{n}.pdf")),
            "Agreement",
            &lines(400, n).join("\n"),
        )
        .unwrap();
    }
    for label in ["first", "second"] {
        let started = std::time::Instant::now();
        let output = run(root, "phrase that is absent");
        println!("{label} search of 500 documents: {:?}", started.elapsed());
        assert_eq!(output, "No matches found");
    }
}
