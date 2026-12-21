//! What GlassPDF's core costs per reader interaction, and how that grows
//! with the page count. Public API only; build in release.
//!
//! ```sh
//! export GLASSPDF_PDFIUM_LIB_DIR=<directory holding libpdfium>
//! cargo run --release --locked --manifest-path bench/Cargo.toml
//! cargo run --release --locked --manifest-path bench/Cargo.toml -- report.pdf
//! cargo run --release --locked --manifest-path bench/Cargo.toml -- --write out/ 120
//! ```
//!
//! With no arguments it measures generated text PDFs of 14, 127 and 378
//! pages (`text_pdf.rs`) and prints the table in `docs/performance.md`. With
//! paths it measures those files. `--write DIR PAGES...` only writes the
//! PDFs, for the desktop's browser probe. `--json` prints raw samples.

mod text_pdf;

use std::path::Path;
use std::time::Instant;

use glasspdf_core::{PdfDocument, PdfError};
use serde_json::{json, Value};

const PAGE_COUNTS: [usize; 3] = [14, 127, 378];
/// A sidebar thumbnail, and a Letter page at twice device pixel ratio.
const THUMBNAIL_PX: u32 = 224;
const FULL_PX: u32 = 1700;
const SCROLL_PAGES: usize = 20;
const SCROLL_THREADS: usize = 4;
/// Matches nothing, so the search walks every page.
const ABSENT_WORD: &str = "zzzunlikelyzzz";
/// A cost is timed at least as often as its caller asks and for
/// `SETTLE_MS`: a millisecond cost sampled a handful of times as the process
/// starts reads up to twice its settled value.
const MAX_RUNS: usize = 200;
const SETTLE_MS: f64 = 100.0;

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The median time of at least `repeats` runs, and the last run's value.
fn timed<T>(repeats: usize, mut work: impl FnMut() -> T) -> (f64, T) {
    let mut samples = Vec::new();
    let mut spent = 0.0;
    let mut last = None;
    while samples.len() < repeats || (spent < SETTLE_MS && samples.len() < MAX_RUNS) {
        let started = Instant::now();
        let value = work();
        samples.push(ms(started));
        spent += samples[samples.len() - 1];
        last = Some(value);
    }
    (median(samples), last.unwrap())
}

/// How much of an import's text GlassWork keeps, and the leading pages it
/// reads to fill that: `artifact_import.rs`, copied here because a core
/// cannot call its host. The desktop's `contract_locks.rs` (LATENCY LOCKS)
/// compares the copy with the host.
const IMPORT_PREVIEW_CHARS: usize = 1800;
const IMPORT_PREVIEW_PARAGRAPHS: usize = 80;

fn preview_paragraphs(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(IMPORT_PREVIEW_PARAGRAPHS)
}

fn pdf_preview_text(document: &PdfDocument) -> Result<String, PdfError> {
    let mut text = String::new();
    for page_number in 1..=document.page_count() {
        if page_number > 1 {
            text.push('\n');
        }
        text.push_str(&document.text_layer(page_number)?.text);
        if text.chars().count() >= IMPORT_PREVIEW_CHARS
            && preview_paragraphs(&text).count() == IMPORT_PREVIEW_PARAGRAPHS
        {
            break;
        }
    }
    Ok(text)
}

/// What GlassWork's import does before the reader mounts (`import_pdf` in
/// `artifact_import.rs`): a lazy open, the page count, the permissions and
/// the leading pages' text.
fn import_like(path: &Path) -> usize {
    let document = PdfDocument::open_reader(std::fs::File::open(path).unwrap()).unwrap();
    document.permissions();
    document.page_count() + pdf_preview_text(&document).unwrap().len()
}

/// What GlassWork's reader open does (`open` in `pdf_handles.rs`): a bytes
/// open (hash, parse, walk), the revision, capabilities, permissions and
/// the page list, which the open's walk kept.
fn reader_open_like(bytes: &[u8]) -> usize {
    let document = PdfDocument::open(bytes.to_vec()).unwrap();
    document.revision().unwrap();
    document.capabilities().unwrap();
    document.permissions();
    document.pages().unwrap().len()
}

fn measure(name: &str, path: &Path) -> Value {
    let bytes = std::fs::read(path).unwrap();
    let lazy = || PdfDocument::open_reader(std::fs::File::open(path).unwrap()).unwrap();

    // The first open of the process also binds PDFium; keep it out.
    drop(PdfDocument::open(bytes.clone()).unwrap());
    let (open_ms, document) = timed(7, || PdfDocument::open(bytes.clone()).unwrap());
    let page_count = document.page_count();
    let (lazy_open_ms, lazy_document) = timed(7, lazy);
    let (first_frame_ms, _) = timed(7, || lazy_document.render_page(1, THUMBNAIL_PX).unwrap());
    // A handle opened from bytes answers `pages` from its open's walk, so
    // the walk is timed on lazy handles, a new one each run.
    let (pages_ms, _) = timed(5, || lazy().pages().unwrap());
    let (plain_text_ms, text) = timed(5, || document.plain_text().unwrap());
    let (import_like_ms, _) = timed(5, || import_like(path));
    let (reader_open_like_ms, _) = timed(5, || reader_open_like(&bytes));

    let middle = (page_count / 2).max(1);
    let mut render = Vec::new();
    let mut encode = Vec::new();
    let mut png_bytes = 0;
    for page in [1, middle, page_count] {
        for _ in 0..5 {
            let started = Instant::now();
            let png = document.render_page(page, FULL_PX).unwrap();
            render.push(ms(started));
            png_bytes = png.len();
            // The same pixels through the core's own encoder call, to split
            // the render into its raster and its encode.
            let pixels = image::load_from_memory(&png).unwrap().to_rgba8();
            let started = Instant::now();
            let mut encoded = Vec::new();
            image::DynamicImage::ImageRgba8(pixels)
                .write_to(
                    &mut std::io::Cursor::new(&mut encoded),
                    image::ImageFormat::Png,
                )
                .unwrap();
            encode.push(ms(started));
        }
    }
    let (render_ms, encode_ms) = (median(render), median(encode));
    let (content_ms, _) = timed(7, || document.page_content(middle).unwrap());
    let (search_ms, hits) = timed(5, || document.search(ABSENT_WORD, 50).unwrap());
    assert!(hits.is_empty(), "{ABSENT_WORD} matched in {name}");

    let scroll_pages = page_count.min(SCROLL_PAGES);
    let started = Instant::now();
    for page in 1..=scroll_pages {
        document.render_page(page, FULL_PX).unwrap();
    }
    let scroll_serial_ms = ms(started);
    // The same pages from four threads on the one handle: only the encodes
    // overlap, because every PDFium call takes the process-wide guard.
    let shared = &document;
    let started = Instant::now();
    std::thread::scope(|scope| {
        for worker in 0..SCROLL_THREADS {
            scope.spawn(move || {
                for page in (worker + 1..=scroll_pages).step_by(SCROLL_THREADS) {
                    shared.render_page(page, FULL_PX).unwrap();
                }
            });
        }
    });
    let scroll_threaded_ms = ms(started);

    json!({
        "document": name,
        "fileBytes": bytes.len(),
        "pages": page_count,
        "plainTextChars": text.len(),
        "openP50Ms": open_ms,
        "lazyOpenP50Ms": lazy_open_ms,
        "pagesP50Ms": pages_ms,
        "plainTextP50Ms": plain_text_ms,
        "importLikeP50Ms": import_like_ms,
        "readerOpenLikeP50Ms": reader_open_like_ms,
        "firstFrameP50Ms": first_frame_ms,
        "renderP50Ms": render_ms,
        "encodeP50Ms": encode_ms,
        "renderPngBytes": png_bytes,
        "pageContentP50Ms": content_ms,
        "searchAbsentP50Ms": search_ms,
        "scrollPages": scroll_pages,
        "scrollSerialMs": scroll_serial_ms,
        "scrollThreadedMs": scroll_threaded_ms,
    })
}

/// The table's rows; `cells` gives one document's cell for each, in order.
const STEPS: [&str; 13] = [
    "`open(bytes)`: hash, parse, walk every page",
    "`open_reader` (lazy): parse only",
    "Lazy open + `pages()`: walk every page",
    "`plain_text()`: every page's text",
    "Import-like: lazy open + page count + the leading pages' text",
    "Reader-open-like: `open(bytes)` + revision + capabilities + permissions + `pages()`",
    "Before the first render request (the two rows above)",
    "First frame: page 1 at 224 px on an open handle",
    "One page at 1,700 px: rasterize + PNG encode",
    "of which rasterize / encode",
    "Page content (text spans, links, annotations)",
    "Search, word absent (walks every page)",
    "20 pages at 1,700 px: one thread / four threads on one handle",
];

fn cells(row: &Value) -> [String; 13] {
    let ms = |key: &str| row[key].as_f64().unwrap();
    let (render, encode) = (ms("renderP50Ms"), ms("encodeP50Ms"));
    [
        format!("{:.1} ms", ms("openP50Ms")),
        format!("{:.2} ms", ms("lazyOpenP50Ms")),
        format!("{:.1} ms", ms("pagesP50Ms")),
        format!("{:.1} ms", ms("plainTextP50Ms")),
        format!("{:.1} ms", ms("importLikeP50Ms")),
        format!("{:.1} ms", ms("readerOpenLikeP50Ms")),
        format!(
            "{} ms",
            grouped((ms("importLikeP50Ms") + ms("readerOpenLikeP50Ms")).round() as u64)
        ),
        format!("{:.2} ms", ms("firstFrameP50Ms")),
        format!("{render:.1} ms"),
        format!("{:.1} / {encode:.1} ms", (render - encode).max(0.0)),
        format!("{:.1} ms", ms("pageContentP50Ms")),
        format!("{:.1} ms", ms("searchAbsentP50Ms")),
        format!(
            "{:.0} / {:.0} ms ({} pages)",
            ms("scrollSerialMs"),
            ms("scrollThreadedMs"),
            row["scrollPages"]
        ),
    ]
}

/// `1234567` as `1,234,567`.
fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

fn table(report: &[Value]) -> String {
    let mut table = String::from("| Step |");
    for row in report {
        table.push_str(&format!(
            " {}, {} pages, {} bytes |",
            row["document"].as_str().unwrap(),
            row["pages"],
            grouped(row["fileBytes"].as_u64().unwrap())
        ));
    }
    table.push_str(&format!("\n|---|{}\n", "---:|".repeat(report.len())));
    let columns: Vec<[String; 13]> = report.iter().map(cells).collect();
    for (index, step) in STEPS.iter().enumerate() {
        table.push_str(&format!("| {step} |"));
        for column in &columns {
            table.push_str(&format!(" {} |", column[index]));
        }
        table.push('\n');
    }
    table
}

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|first| first == "--write") {
        let directory =
            std::path::PathBuf::from(arguments.get(1).expect("usage: --write DIRECTORY PAGES..."));
        std::fs::create_dir_all(&directory).unwrap();
        for pages in &arguments[2..] {
            let pages: usize = pages.parse().expect("a page count");
            let path = directory.join(format!("text-{pages}p.pdf"));
            std::fs::write(&path, text_pdf::text_pdf(pages)).unwrap();
            println!("{}", path.display());
        }
        return;
    }
    let as_json = arguments.iter().any(|argument| argument == "--json");
    arguments.retain(|argument| argument != "--json");
    let report: Vec<Value> = if arguments.is_empty() {
        // The lazy open reads from a file, so the generated PDFs go to disk.
        let directory = std::env::temp_dir().join(format!("glasspdf-bench-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let report = PAGE_COUNTS
            .iter()
            .map(|&pages| {
                let path = directory.join(format!("text-{pages}p.pdf"));
                std::fs::write(&path, text_pdf::text_pdf(pages)).unwrap();
                measure("text", &path)
            })
            .collect();
        std::fs::remove_dir_all(&directory).unwrap();
        report
    } else {
        arguments
            .iter()
            .map(|path| {
                let path = Path::new(path);
                let name = path.file_name().unwrap().to_string_lossy();
                measure(&name, path)
            })
            .collect()
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        print!("{}", table(&report));
    }
}
