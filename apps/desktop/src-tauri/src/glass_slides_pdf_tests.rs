use super::*;
use crate::glass_slides::SlidesDescriptor;
use std::cell::Cell;
use std::io::{Read, Write};
use std::path::PathBuf;

const REPORT: &[u8] = include_bytes!("../fixtures/slides/report.pptx");
const SMARTART: &[u8] = include_bytes!("../fixtures/slides/ole-smartart.pptx");

fn open(bytes: &[u8]) -> SlidesDocument {
    SlidesDocument::open(bytes.to_vec()).unwrap()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides")
}

/// Every deck in the host corpus, by file name.
fn corpus() -> Vec<(String, SlidesDocument)> {
    let mut decks: Vec<_> = std::fs::read_dir(fixtures())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| matches!(value, "pptx" | "pptm" | "potx"))
        })
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let document = SlidesDocument::open(std::fs::read(&path).unwrap())
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            (name, document)
        })
        .collect();
    decks.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(decks.len() >= 10, "the corpus shrank to {}", decks.len());
    decks
}

/// A deck written into a fresh directory, as a user's file would be.
fn deck_in(dir: &Path, bytes: &[u8]) -> PathBuf {
    let path = dir.join("deck.pptx");
    std::fs::write(&path, bytes).unwrap();
    path
}

/// The directory's file names, so a refusal can be shown to write nothing.
fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn ready() -> ChromiumStatus {
    ChromiumStatus::Ready {
        path: "/test/chromium".into(),
        source: "pinned-download",
        revision: chromium::PINNED_REVISION,
    }
}

fn report(slide_index: usize, status: SlidesOracleStatus) -> SlidesOracleReport {
    SlidesOracleReport {
        status,
        detail: format!("test {status:?}"),
        slide_index,
        chromium_revision: chromium::PINNED_REVISION,
        chromium_source: Some("pinned-download".into()),
        tolerance_pt: glass_slides_oracle::TOLERANCE_PT,
        lines_compared: 0,
        objects_skipped: 0,
        deltas: Vec::new(),
    }
}

/// A browser that answers from its fields and counts what it was asked. A
/// slide with no measured lines is `stale` without asking it, as the oracle
/// answers; `layout` answers every other slide.
struct FakeBrowser {
    status: ChromiumStatus,
    layout: SlidesOracleStatus,
    pdf: Result<Vec<u8>, String>,
    asked_status: Cell<usize>,
    printed: Cell<usize>,
}

impl FakeBrowser {
    fn new(status: ChromiumStatus) -> Self {
        Self {
            status,
            layout: SlidesOracleStatus::Agree,
            pdf: Err("this test never prints".into()),
            asked_status: Cell::new(0),
            printed: Cell::new(0),
        }
    }
}

impl PdfBrowser for FakeBrowser {
    fn status(&self) -> ChromiumStatus {
        self.asked_status.set(self.asked_status.get() + 1);
        self.status.clone()
    }

    fn check_layout(&self, input: OracleInput, _ready: &ChromiumStatus) -> SlidesOracleReport {
        if !input.has_lines() {
            let mut answer = report(0, SlidesOracleStatus::Stale);
            answer.detail = "This slide has no text whose fit the preview measures".into();
            answer.chromium_source = None;
            return answer;
        }
        let mut answer = report(0, self.layout);
        answer.detail = match self.layout {
            SlidesOracleStatus::Stale => {
                "Not checked: the browser engine failed (the job timed out).".into()
            }
            layout => format!("{layout:?} for this slide."),
        };
        answer
    }

    fn print(&self, _html: String) -> Result<Vec<u8>, HeadlessError> {
        self.printed.set(self.printed.get() + 1);
        self.pdf.clone().map_err(HeadlessError::Failed)
    }
}

/// `Ok` with PDFium, `None` (and why) when this machine has no PDFium.
fn pdfium_or_skip<T>(result: Result<T, String>, what: &str) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) if crate::document_extract::pdfium_unavailable(&error) => {
            eprintln!("Skipping {what}: no PDFium on this machine ({error})");
            None
        }
        Err(error) => panic!("{what} failed: {error}"),
    }
}

/// Unit: the report deck draws everything it has, so it composes with no
/// gaps into one section per slide, an `@page` of the slide's size
/// with no margin, and each bundled face once.
#[test]
fn the_report_deck_composes_one_page_per_slide_with_no_gaps() {
    let document = open(REPORT);
    let composed = compose(&document).unwrap();
    let SlidesDescriptor { width, height, .. } = document.descriptor();
    assert!(composed.gaps.is_empty(), "{:?}", composed.gaps);
    assert_eq!(composed.html.matches("<section>").count(), 2);
    assert!(
        composed
            .html
            .contains(&format!("@page{{size:{width}pt {height}pt;margin:0}}")),
        "{}",
        &composed.html[..400]
    );
    assert_eq!(composed.draws_text, vec![true, true]);
    // The preview's warnings come with it, once each, naming their slides:
    // the PDF draws the table without the style the preview does not apply.
    let table_style = composed
        .warnings
        .iter()
        .find(|warning| warning.warning.contains("which the preview does not apply"))
        .unwrap_or_else(|| panic!("{:?}", composed.warnings));
    assert_eq!(table_style.slide_indices, vec![1]);
    let told: std::collections::BTreeSet<&String> = composed
        .warnings
        .iter()
        .map(|warning| &warning.warning)
        .collect();
    assert_eq!(told.len(), composed.warnings.len());
    let mut faces = Vec::new();
    for slide in 0..2 {
        for face in document.render(slide).unwrap().faces {
            if !faces.contains(&face) {
                faces.push(face);
            }
        }
    }
    assert!(!faces.is_empty());
    for face in &faces {
        let css = slide_face_css(face).unwrap();
        assert_eq!(composed.html.matches(css).count(), 1, "{face}");
    }
    // The slides' own SVGs carry no faces: the document holds them once.
    assert_eq!(composed.html.matches("@font-face").count(), faces.len());
}

/// Lock: the gap inventory restates the core render's drawing rules, so it
/// is checked against the render itself. On every slide of every corpus
/// deck, the dashed placeholder boxes the SVG draws are exactly the
/// `retained_box` gaps, and the corpus has some.
#[test]
fn placeholder_boxes_match_the_dashed_boxes_the_render_draws() {
    let mut kinds = Vec::new();
    for (name, document) in corpus() {
        let composed = compose(&document).unwrap();
        for slide in 0..document.descriptor().slides.len() {
            let boxes = document
                .render(slide)
                .unwrap()
                .svg
                .matches("stroke-dasharray=\"4 3\"")
                .count();
            let listed = composed
                .gaps
                .iter()
                .filter(|gap| gap.slide_index == slide && gap.kind == SlidesPdfGapKind::RetainedBox)
                .count();
            assert_eq!(listed, boxes, "{name} slide {}", slide + 1);
        }
        kinds.extend(composed.gaps.iter().map(|gap| gap.kind));
        kinds.dedup();
        println!(
            "{name}: {} slides, gaps {:?}",
            document.descriptor().slides.len(),
            composed
                .gaps
                .iter()
                .map(|gap| (gap.slide_index, gap.kind, &gap.name))
                .collect::<Vec<_>>()
        );
    }
    assert!(
        kinds.contains(&SlidesPdfGapKind::RetainedBox),
        "no corpus deck has a retained box: {kinds:?}"
    );
}

/// The SmartArt deck refuses, naming the object, before the browser is
/// even resolved, and writes nothing.
#[test]
fn a_smartart_deck_refuses_unless_gaps_are_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), SMARTART);
    let browser = FakeBrowser::new(ready());
    let error = export(&open(SMARTART), &source, false, &browser).unwrap_err();
    assert!(
        error.contains("would print as a placeholder box"),
        "{error}"
    );
    assert!(error.contains("Allow these gaps"), "{error}");
    assert_eq!(browser.asked_status.get(), 0, "the browser was resolved");
    assert_eq!(files(dir.path()), vec!["deck.pptx"]);
    let composed = compose(&open(SMARTART)).unwrap();
    assert!(composed
        .gaps
        .iter()
        .any(|gap| gap.opaque_kind == Some(SlidesOpaqueKind::SmartArt)));
}

/// With no browser ready, or one that turns out unavailable when printing,
/// the export says the renderer is unavailable and writes nothing.
#[test]
fn an_absent_browser_refuses_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), REPORT);
    let missing = ChromiumStatus::NotInstalled {
        revision: chromium::PINNED_REVISION,
        approx_mb: chromium::APPROX_DOWNLOAD_MB,
    };
    let browser = FakeBrowser::new(missing.clone());
    let error = export(&open(REPORT), &source, false, &browser).unwrap_err();
    assert!(
        error.starts_with("The PDF renderer is unavailable"),
        "{error}"
    );
    assert!(error.contains("Nothing was written"), "{error}");
    assert_eq!(browser.printed.get(), 0);

    struct VanishingBrowser(ChromiumStatus);
    impl PdfBrowser for VanishingBrowser {
        fn status(&self) -> ChromiumStatus {
            ready()
        }
        fn check_layout(&self, _: OracleInput, _: &ChromiumStatus) -> SlidesOracleReport {
            report(0, SlidesOracleStatus::Agree)
        }
        fn print(&self, _: String) -> Result<Vec<u8>, HeadlessError> {
            Err(HeadlessError::Unavailable(self.0.clone()))
        }
    }
    let error = export(&open(REPORT), &source, false, &VanishingBrowser(missing)).unwrap_err();
    assert!(
        error.starts_with("The PDF renderer is unavailable"),
        "{error}"
    );
    assert_eq!(files(dir.path()), vec!["deck.pptx"]);
}

/// A browser that downloads on demand has started its one-time download by
/// the time it says it is not ready, so the refusal says so and ends with
/// what to do, instead of only "not installed".
#[test]
fn a_downloading_browser_says_so_and_when_to_export_again() {
    struct OnDemandBrowser(FakeBrowser);
    impl PdfBrowser for OnDemandBrowser {
        fn status(&self) -> ChromiumStatus {
            self.0.status()
        }
        fn check_layout(&self, input: OracleInput, ready: &ChromiumStatus) -> SlidesOracleReport {
            self.0.check_layout(input, ready)
        }
        fn print(&self, html: String) -> Result<Vec<u8>, HeadlessError> {
            self.0.print(html)
        }
        fn downloads_on_demand(&self) -> bool {
            true
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), REPORT);
    for status in [
        ChromiumStatus::NotInstalled {
            revision: chromium::PINNED_REVISION,
            approx_mb: chromium::APPROX_DOWNLOAD_MB,
        },
        ChromiumStatus::Downloading {
            revision: chromium::PINNED_REVISION,
            approx_mb: chromium::APPROX_DOWNLOAD_MB,
        },
    ] {
        let browser = OnDemandBrowser(FakeBrowser::new(status));
        let error = export(&open(REPORT), &source, false, &browser).unwrap_err();
        assert!(
            error.starts_with("The PDF renderer is unavailable"),
            "{error}"
        );
        assert!(
            error.contains("GlassWork is downloading Chromium revision"),
            "{error}"
        );
        assert!(error.ends_with("Export again in a minute."), "{error}");
        assert_eq!(browser.0.printed.get(), 0);
    }
    // Before the user allows the download nothing is on its way: the refusal
    // says the download waits for them, never that it is running.
    let browser = OnDemandBrowser(FakeBrowser::new(ChromiumStatus::ConsentNeeded {
        revision: chromium::PINNED_REVISION,
        approx_mb: chromium::APPROX_DOWNLOAD_MB,
    }));
    let error = export(&open(REPORT), &source, false, &browser).unwrap_err();
    assert!(error.contains("waits for the user to allow it"), "{error}");
    assert!(!error.contains("is downloading"), "{error}");
    assert_eq!(browser.0.printed.get(), 0);
    assert_eq!(files(dir.path()), vec!["deck.pptx"]);
}

/// The N1 gate: a slide whose lines the browser lays out differently from
/// the preview refuses the export before it prints.
#[test]
fn a_slide_the_browser_lays_out_differently_refuses_the_export() {
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), REPORT);
    let mut browser = FakeBrowser::new(ready());
    browser.layout = SlidesOracleStatus::Disagree;
    let error = export(&open(REPORT), &source, false, &browser).unwrap_err();
    assert!(
        error.starts_with("Slide 1 would print differently from the preview"),
        "{error}"
    );
    assert_eq!(browser.printed.get(), 0, "it printed anyway");
    assert_eq!(files(dir.path()), vec!["deck.pptx"]);
}

/// The N1 gate does not pass a check that could not run: a slide with
/// measured lines whose check comes back `stale` (the browser failed, timed
/// out or answered unreadably) refuses the export before it prints.
#[test]
fn a_slide_whose_layout_check_could_not_run_refuses_the_export() {
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), REPORT);
    let mut browser = FakeBrowser::new(ready());
    browser.layout = SlidesOracleStatus::Stale;
    let error = export(&open(REPORT), &source, false, &browser).unwrap_err();
    assert_eq!(
        error,
        "Slide 1's layout could not be checked: Not checked: the browser engine failed (the job timed out). Nothing was written."
    );
    assert_eq!(browser.printed.get(), 0, "it printed anyway");
    assert_eq!(files(dir.path()), vec!["deck.pptx"]);
}

/// A PDF of one page per text, each 720 x 405 pt (the corpus slide size)
/// with the text in Helvetica: what a print of the slides would look like
/// to the read-back.
fn slide_pdf(texts: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..texts.len())
        .map(|page| format!("{} 0 R", 4 + 2 * page))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            texts.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (page, text) in texts.iter().enumerate() {
        let content = format!("BT /F1 24 Tf 72 300 Td ({text}) Tj ET");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 720 405] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * page
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    pdf
}

/// An export that passes every gate writes the printed bytes to `deck.pdf`;
/// a second export of the same deck goes to `deck_v02.pdf` and leaves the
/// first untouched. The receipt names the file, the deck and revision
/// printed, the browser, the checks and the read-back.
#[test]
fn an_export_writes_the_next_free_pdf_and_never_over_an_existing_one() {
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), REPORT);
    let document = open(REPORT);
    let first = slide_pdf(&["Quarterly results", "Second slide"]);
    let mut browser = FakeBrowser::new(ready());
    browser.pdf = Ok(first.clone());
    let Some(receipt) = pdfium_or_skip(
        export(&document, &source, false, &browser),
        "the first export's read-back",
    ) else {
        return;
    };
    assert_eq!(
        Path::new(&receipt.path),
        dir.path().join("deck.pdf"),
        "{receipt:?}"
    );
    assert_eq!(std::fs::read(&receipt.path).unwrap(), first);
    assert_eq!(receipt.source_path, source.to_string_lossy());
    assert_eq!(&receipt.source_revision, document.revision());
    assert_eq!(receipt.fidelity, "glassslides_preview");
    assert_eq!(receipt.chromium_revision, chromium::PINNED_REVISION);
    assert_eq!(receipt.chromium_source, "pinned-download");
    assert_eq!(
        (receipt.page_width_pt, receipt.page_height_pt),
        (720.0, 405.0)
    );
    assert!(receipt.gaps.is_empty(), "{:?}", receipt.gaps);
    assert_eq!(
        receipt
            .layout_checks
            .iter()
            .map(|check| check.status)
            .collect::<Vec<_>>(),
        vec![SlidesOracleStatus::Agree; 2]
    );
    assert_eq!(
        receipt.verification,
        SlidesPdfVerification {
            pages: 2,
            max_page_size_delta_pt: 0.0,
            page_size_tolerance_pt: PAGE_SIZE_TOLERANCE_PT,
            pages_with_text: 2,
        }
    );
    assert!(receipt
        .preview_warnings
        .iter()
        .any(|warning| warning.slide_indices == [1]));
    assert_eq!(browser.printed.get(), 1);

    let second = slide_pdf(&["Printed again", "Second slide"]);
    browser.pdf = Ok(second.clone());
    let again = export(&document, &source, false, &browser).unwrap();
    assert_eq!(Path::new(&again.path), dir.path().join("deck_v02.pdf"));
    assert_eq!(std::fs::read(&again.path).unwrap(), second);
    assert_eq!(
        std::fs::read(dir.path().join("deck.pdf")).unwrap(),
        first,
        "the second export wrote over the first"
    );
    assert_eq!(
        files(dir.path()),
        vec!["deck.pdf", "deck.pptx", "deck_v02.pdf"]
    );
}

/// A slide with no measured text is recorded `stale` and still prints: it
/// had nothing to compare, unlike a check that could not run. Gaps the
/// caller allowed are listed in the receipt.
#[test]
fn a_slide_with_no_measured_text_is_recorded_stale_and_prints() {
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), SMARTART);
    let mut browser = FakeBrowser::new(ready());
    browser.pdf = Ok(slide_pdf(&["Diagram"]));
    let Some(receipt) = pdfium_or_skip(
        export(&open(SMARTART), &source, true, &browser),
        "the SmartArt export's read-back",
    ) else {
        return;
    };
    assert_eq!(receipt.layout_checks.len(), 1);
    assert_eq!(receipt.layout_checks[0].status, SlidesOracleStatus::Stale);
    assert_eq!(
        receipt
            .gaps
            .iter()
            .map(|gap| (gap.kind, gap.opaque_kind))
            .collect::<Vec<_>>(),
        compose(&open(SMARTART))
            .unwrap()
            .gaps
            .iter()
            .map(|gap| (gap.kind, gap.opaque_kind))
            .collect::<Vec<_>>()
    );
    assert!(receipt
        .gaps
        .iter()
        .any(|gap| gap.opaque_kind == Some(SlidesOpaqueKind::SmartArt)));
    assert_eq!(files(dir.path()), vec!["deck.pdf", "deck.pptx"]);
}

/// Rewrite `part` of the package `bytes` by `replacements`, each of which
/// must match once.
fn patched(bytes: &[u8], part: &str, replacements: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut output = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        if name == part {
            let mut text = String::from_utf8(content).unwrap();
            for (from, to) in replacements {
                assert_eq!(text.matches(from).count(), 1, "{from}");
                text = text.replace(from, to);
            }
            content = text.into_bytes();
        }
        output
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        output.write_all(&content).unwrap();
    }
    output.finish().unwrap().into_inner()
}

/// The report deck with a master group the preview leaves undrawn (a box
/// but no child space, so retained) and a slide-1 text box with no
/// transform. No corpus deck has either.
fn report_with_undrawn_objects() -> Vec<u8> {
    let emblem = "<p:grpSp><p:nvGrpSpPr><p:cNvPr id=\"60\" name=\"Emblem\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"100\" cy=\"100\"/></a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id=\"64\" name=\"Motto\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>Since 1901</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp></p:spTree>";
    let note = "<p:sp><p:nvSpPr><p:cNvPr id=\"9\" name=\"Floating note\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Draft</a:t></a:r></a:p></p:txBody></p:sp></p:spTree>";
    let bytes = patched(
        REPORT,
        "ppt/slideMasters/slideMaster1.xml",
        &[("</p:spTree>", emblem)],
    );
    patched(&bytes, "ppt/slides/slide1.xml", &[("</p:spTree>", note)])
}

/// Undrawn master or layout artwork and an object with no position are
/// gaps: listed by kind on each slide that shows them, and refused, naming
/// each, unless allowed.
#[test]
fn undrawn_artwork_and_unplaced_objects_refuse_unless_gaps_are_allowed() {
    let bytes = report_with_undrawn_objects();
    let document = open(&bytes);
    let listed: Vec<_> = compose(&document)
        .unwrap()
        .gaps
        .into_iter()
        .map(|gap| (gap.slide_index, gap.name, gap.kind))
        .collect();
    assert_eq!(
        listed,
        vec![
            (0, "Emblem".to_string(), SlidesPdfGapKind::UndrawnArtwork),
            (0, "Floating note".to_string(), SlidesPdfGapKind::Unplaced),
            (1, "Emblem".to_string(), SlidesPdfGapKind::UndrawnArtwork),
        ]
    );
    let dir = tempfile::tempdir().unwrap();
    let source = deck_in(dir.path(), &bytes);
    let browser = FakeBrowser::new(ready());
    let error = export(&document, &source, false, &browser).unwrap_err();
    assert_eq!(
        error,
        "The PDF would not match the deck: slide 1: 'Emblem' is master or layout artwork the preview does not draw; slide 1: 'Floating note' has no position, so it would not print; slide 2: 'Emblem' is master or layout artwork the preview does not draw. Allow these gaps to export anyway; nothing was written."
    );
    assert_eq!(browser.asked_status.get(), 0, "the browser was resolved");
    assert_eq!(files(dir.path()), vec!["deck.pptx"]);
}

/// The receipt lists exactly the slide objects whose text the preview
/// reports overflowing, on every slide of every corpus deck, and the corpus
/// has some. Overflow never refuses: those decks have no gaps.
#[test]
fn the_receipt_lists_each_object_whose_text_overflows() {
    let mut overflowing = Vec::new();
    for (name, document) in corpus() {
        let composed = compose(&document).unwrap();
        for slide in 0..document.descriptor().slides.len() {
            let reported: Vec<String> = document
                .render(slide)
                .unwrap()
                .text_fit
                .into_iter()
                .filter(|fit| fit.status == SlideTextFitStatus::Overflow)
                .map(|fit| fit.shape_id)
                .collect();
            let listed: Vec<String> = composed
                .overflowing_text
                .iter()
                .filter(|overflow| overflow.slide_index == slide)
                .map(|overflow| overflow.shape_id.clone())
                .collect();
            assert_eq!(listed, reported, "{name} slide {}", slide + 1);
        }
        overflowing.extend(composed.overflowing_text.iter().map(|overflow| {
            format!(
                "{name} slide {} '{}'",
                overflow.slide_index + 1,
                overflow.name
            )
        }));
    }
    println!("overflowing text: {overflowing:?}");
    assert!(
        overflowing
            .iter()
            .any(|entry| entry.starts_with("inherited.pptx slide 1 '")),
        "{overflowing:?}"
    );
}

/// The read-back gate: PDFium must find one page per slide, each the
/// slide's size, before anything is written. A Letter page fails both.
#[test]
fn a_printed_pdf_of_the_wrong_pages_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let letter = dir.path().join("letter.pdf");
    crate::document_extract::create_text_pdf(&letter, "Letter", "One page of text").unwrap();
    let bytes = std::fs::read(&letter).unwrap();
    let Some(error) = pdfium_or_skip(
        match verify(&bytes, 612.0, 792.0, &[true, true]) {
            Ok(verification) => panic!("two slides passed one page: {verification:?}"),
            Err(error) => Ok(error),
        },
        "the page-count read-back",
    ) else {
        return;
    };
    assert_eq!(
        error,
        "The printed PDF has 1 pages for 2 slides; nothing was written"
    );
    let error = verify(&bytes, 720.0, 405.0, &[true]).unwrap_err();
    assert!(
        error.starts_with("The printed PDF page 1 is 612 x 792 pt, not the slide's 720 x 405 pt"),
        "{error}"
    );
    // Within the tolerance it passes, and counts the text it found.
    let verification = verify(&bytes, 612.3, 791.7, &[true]).unwrap();
    assert_eq!(verification.pages, 1);
    assert_eq!(verification.pages_with_text, 1);
    assert!((verification.max_page_size_delta_pt - 0.3).abs() < 1e-3);

    // The whole export, end to end, refuses that print and writes nothing.
    let source = deck_in(dir.path(), REPORT);
    let mut browser = FakeBrowser::new(ready());
    browser.pdf = Ok(bytes);
    let error = export(&open(REPORT), &source, false, &browser).unwrap_err();
    assert!(error.contains("has 1 pages for 2 slides"), "{error}");
    assert_eq!(files(dir.path()), vec!["deck.pptx", "letter.pdf"]);
}

/// A page whose slide draws text must have selectable text: a printed page
/// of rasterized or missing text is refused.
#[test]
fn a_page_without_selectable_text_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let blank = dir.path().join("blank.pdf");
    crate::document_extract::create_text_pdf(&blank, " ", " ").unwrap();
    let bytes = std::fs::read(&blank).unwrap();
    let Some(error) = pdfium_or_skip(
        match verify(&bytes, 612.0, 792.0, &[true]) {
            Ok(verification) => panic!("a blank page passed: {verification:?}"),
            Err(error) => Ok(error),
        },
        "the selectable-text read-back",
    ) else {
        return;
    };
    assert_eq!(
        error,
        "The printed PDF page 1 has no selectable text, though its slide draws text; nothing was written"
    );
    let verification = verify(&bytes, 612.0, 792.0, &[false]).unwrap();
    assert_eq!(verification.pages_with_text, 0);
}

/// Each `<text>` line the SVG draws, as the reader sees it: the text of its
/// spans with entities decoded, whitespace removed.
fn drawn_lines(svg: &str) -> Vec<String> {
    let line = regex::Regex::new(r#"<text id="[^"]*-line-\d+"[^>]*>(.*?)</text>"#).unwrap();
    let tag = regex::Regex::new(r"<[^>]+>").unwrap();
    line.captures_iter(svg)
        .map(|capture| {
            squeeze(
                &tag.replace_all(&capture[1], "")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&apos;", "'")
                    .replace("&amp;", "&"),
            )
        })
        .filter(|line| !line.is_empty())
        .collect()
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

/// A page's selectable text, whitespace removed.
fn page_text(pdf: &crate::glass_pdf::PdfDocument, page: usize) -> String {
    squeeze(
        &pdf.page_content(page)
            .unwrap()
            .text_spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>(),
    )
}

/// The decks the browser tests export, with whether each needs its gaps
/// allowed.
const PRINTED: &[(&str, bool)] = &[
    ("report.pptx", false),
    ("template.pptx", false),
    ("inherited.pptx", false),
    ("sections.pptx", false),
    ("reordered.pptx", false),
    ("animations.pptx", false),
    ("comments-modern.pptx", false),
    ("embedded-font.pptx", false),
    ("media.pptx", false),
    ("groups-connectors.pptx", true),
    ("charts.pptx", true),
    ("ole-smartart.pptx", true),
    ("cjk-rtl.pptx", true),
    ("large-deck.pptx", false),
];

/// Export `name` through the pinned Chromium into `dir`, timing it.
fn export_fixture(dir: &Path, name: &str, allow: bool) -> (SlidesDocument, SlidesPdfExport, f64) {
    let bytes = std::fs::read(fixtures().join(name)).unwrap();
    let source = dir.join(name);
    std::fs::write(&source, &bytes).unwrap();
    let document = open(&bytes);
    let started = std::time::Instant::now();
    let receipt = export(&document, &source, allow, &PinnedChromium)
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    (document, receipt, started.elapsed().as_secs_f64())
}

/// Opt-in, and never a download: the pinned Chromium must already be
/// installed (`chromium::resolve(false)`), and PDFium present.
///
/// ```text
/// cargo test --lib glass_slides_pdf::tests::the_pinned_chromium -- --ignored --nocapture
/// ```
///
/// Each corpus deck is exported for real, then PDFium, a reader independent
/// of the browser, reopens the file written: one page per slide at the
/// slide's size, and every line of text the preview draws is in its page's
/// text layer. The layout check agreed or was stale on every slide.
#[test]
#[ignore = "needs the pinned Chromium installed; run with --ignored"]
fn the_pinned_chromium_prints_each_slide_as_the_preview_draws_it() {
    let status = chromium::resolve(false);
    assert!(
        status.executable().is_some(),
        "install the pinned Chromium first: {}",
        status.detail()
    );
    let dir = tempfile::tempdir().unwrap();
    for (name, allow) in PRINTED {
        let (document, receipt, seconds) = export_fixture(dir.path(), name, *allow);
        let descriptor = document.descriptor();
        let slides = descriptor.slides.len();
        let pdf = crate::glass_pdf::PdfDocument::open(std::fs::read(&receipt.path).unwrap())
            .expect("PDFium reads the export");
        let pages = pdf.pages().unwrap();
        assert_eq!(pages.len(), slides, "{name}");
        let mut lines = 0;
        // Text a bundled face has no glyph for prints in a fallback face;
        // the export refuses it unless allowed, and its text layer is not
        // the preview's, so those slides' lines are not compared.
        let unmeasured: Vec<usize> = receipt
            .gaps
            .iter()
            .filter(|gap| gap.kind == SlidesPdfGapKind::UnmeasuredGlyphs)
            .map(|gap| gap.slide_index)
            .collect();
        let mut unmeasured = unmeasured;
        unmeasured.dedup();
        for (index, page) in pages.iter().enumerate() {
            assert!(
                (f64::from(page.width_points) - descriptor.width).abs() <= PAGE_SIZE_TOLERANCE_PT
                    && (f64::from(page.height_points) - descriptor.height).abs()
                        <= PAGE_SIZE_TOLERANCE_PT,
                "{name} page {}: {} x {}",
                index + 1,
                page.width_points,
                page.height_points
            );
            if unmeasured.contains(&index) {
                continue;
            }
            let text = page_text(&pdf, index + 1);
            for line in drawn_lines(&document.render(index).unwrap().svg) {
                assert!(
                    text.contains(&line),
                    "{name} page {} lacks {line:?} in {text:?}",
                    index + 1
                );
                lines += 1;
            }
        }
        let agreed = receipt
            .layout_checks
            .iter()
            .filter(|check| check.status == SlidesOracleStatus::Agree)
            .count();
        assert_eq!(receipt.layout_checks.len(), slides);
        println!(
            "{name}: {slides} pages {} x {} pt (largest page delta {:.4} pt), {lines} drawn lines found ({} slides with unmeasured glyphs not compared), layout agree {agreed}/{slides} (rest stale), {} gaps, {} overflowing, {} bytes, {seconds:.2}s",
            pages[0].width_points,
            pages[0].height_points,
            receipt.verification.max_page_size_delta_pt,
            unmeasured.len(),
            receipt.gaps.len(),
            receipt.overflowing_text.len(),
            std::fs::metadata(&receipt.path).unwrap().len()
        );
    }
}

/// A page of `pdf` as RGBA pixels, `width` wide.
fn raster(pdf: &crate::glass_pdf::PdfDocument, page: usize, width: u32) -> image::RgbaImage {
    image::load_from_memory(&pdf.render_page(page, width).unwrap())
        .unwrap()
        .to_rgba8()
}

/// The mean absolute difference per channel (0-255) of two rasters cut to
/// their common size, and the share of pixels whose largest channel
/// difference is over 64.
fn pixel_delta(ours: &image::RgbaImage, theirs: &image::RgbaImage) -> (f64, f64) {
    let (width, height) = (
        ours.width().min(theirs.width()),
        ours.height().min(theirs.height()),
    );
    let (mut sum, mut far) = (0u64, 0u64);
    for y in 0..height {
        for x in 0..width {
            let (a, b) = (ours.get_pixel(x, y).0, theirs.get_pixel(x, y).0);
            let mut widest = 0;
            for channel in 0..3 {
                let delta = a[channel].abs_diff(b[channel]);
                sum += u64::from(delta);
                widest = widest.max(delta);
            }
            far += u64::from(widest > 64);
        }
    }
    let pixels = f64::from(width) * f64::from(height);
    (sum as f64 / (pixels * 3.0), far as f64 / pixels)
}

/// The independent fidelity reference: LibreOffice, reading the PPTX
/// itself, renders the same decks, and its PDF is compared with the
/// export. Opt-in; it needs the pinned Chromium (never downloaded),
/// LibreOffice and PDFium, and asserts rather than skips without them.
///
/// ```text
/// cargo test --lib glass_slides_pdf::tests::libreoffice -- --ignored --nocapture
/// ```
///
/// It asserts what both must agree on: the page count, each page's size
/// within `PAGE_SIZE_TOLERANCE_PT`, and, for a deck with no gaps, every
/// word LibreOffice prints on a page is in the export's page (text recall
/// 1). Pixels are recorded, not asserted, since the renderers are expected
/// to differ (LibreOffice refits autofit text, the preview keeps the stored
/// scale): the pixel delta compares 960-pixel-wide rasters of both made by
/// PDFium. The first five pages of a deck are compared.
#[test]
#[ignore = "needs the pinned Chromium, LibreOffice and PDFium; run with --ignored"]
fn libreoffice_renders_the_exported_decks_to_the_same_pages() {
    let status = chromium::resolve(false);
    assert!(
        status.executable().is_some(),
        "install the pinned Chromium first: {}",
        status.detail()
    );
    let binary = crate::agent::office_support::office_binary()
        .expect("no LibreOffice found: install it before running this test");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    println!("| Deck | Pages | Page size (export / LibreOffice, pt) | Text recall, worst page | Mean pixel delta, worst page | Pixels over 64, worst page |");
    println!("|---|---|---|---|---|---|");
    for (name, allow) in PRINTED {
        let (_, receipt, _) = export_fixture(dir.path(), name, *allow);
        let converted =
            runtime.block_on(crate::agent::artifact_verify_tool::convert_office_to_pdf(
                &dir.path().join(name),
                Some(dir.path()),
                binary,
            ));
        assert_eq!(converted["status"], "rendered", "{name}: {converted}");
        let ours =
            crate::glass_pdf::PdfDocument::open(std::fs::read(&receipt.path).unwrap()).unwrap();
        let theirs = crate::glass_pdf::PdfDocument::open(
            std::fs::read(converted["path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let (our_pages, their_pages) = (ours.pages().unwrap(), theirs.pages().unwrap());
        assert_eq!(our_pages.len(), their_pages.len(), "{name}");
        let (mut recall, mut mean, mut far) = (1.0f64, 0.0f64, 0.0f64);
        for (index, (our, their)) in our_pages.iter().zip(&their_pages).enumerate().take(5) {
            assert!(
                (our.width_points - their.width_points).abs() <= PAGE_SIZE_TOLERANCE_PT as f32
                    && (our.height_points - their.height_points).abs()
                        <= PAGE_SIZE_TOLERANCE_PT as f32,
                "{name} page {}: {} x {} against LibreOffice's {} x {}",
                index + 1,
                our.width_points,
                our.height_points,
                their.width_points,
                their.height_points
            );
            let text = page_text(&ours, index + 1);
            let words: Vec<String> = theirs
                .page_content(index + 1)
                .unwrap()
                .text_spans
                .iter()
                .map(|span| squeeze(&span.text))
                .filter(|word| !word.is_empty())
                .collect();
            if !words.is_empty() {
                let found = words
                    .iter()
                    .filter(|word| text.contains(word.as_str()))
                    .count();
                recall = recall.min(found as f64 / words.len() as f64);
            }
            let (page_mean, page_far) = pixel_delta(
                &raster(&ours, index + 1, 960),
                &raster(&theirs, index + 1, 960),
            );
            mean = mean.max(page_mean);
            far = far.max(page_far);
        }
        if !allow {
            assert_eq!(
                recall, 1.0,
                "{name}: LibreOffice prints words the export lacks"
            );
        }
        println!(
            "| {name} | {} | {} x {} / {} x {} | {:.3} | {mean:.2} | {:.4} |",
            our_pages.len(),
            our_pages[0].width_points,
            our_pages[0].height_points,
            their_pages[0].width_points,
            their_pages[0].height_points,
            recall,
            far
        );
    }
}
