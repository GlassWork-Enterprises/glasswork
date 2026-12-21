//! What GlassDocx's core costs per editor interaction, and how that grows
//! with the document. Public API only; build in release.
//!
//! ```sh
//! cargo run --release --locked --manifest-path bench/Cargo.toml
//! cargo run --release --locked --manifest-path bench/Cargo.toml -- report.docx
//! cargo run --release --locked --manifest-path bench/Cargo.toml -- --write out/ 30 300
//! ```
//!
//! With no arguments it measures generated memos of 10, 100 and 300 pages
//! (`memo.rs`) and prints the table in `docs/performance.md`. With paths it
//! measures those files. `--write DIR PAGES...` only writes the memos, plain
//! and paged, for the desktop's browser probe. `--json` prints raw samples.

mod memo;

use std::time::Instant;

use glassdocx_core::{DocxDocument, DocxOperation, DocxTransaction};
use serde_json::{json, Value};

const MAIN_PART: &str = "word/document.xml";
const MEMO_PAGES: [usize; 3] = [10, 100, 300];
const CHAINED_EDITS: usize = 10;
/// A cost is timed at least `MIN_RUNS` times and for `SETTLE_MS`: a
/// millisecond cost sampled a handful of times as the process starts reads
/// up to twice its settled value.
const MIN_RUNS: usize = 7;
const MAX_RUNS: usize = 200;
const SETTLE_MS: f64 = 100.0;

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The median time of `work` on what `prepare` hands it. Preparing an input
/// and dropping an output are not timed.
fn settled<I, T>(mut prepare: impl FnMut() -> I, mut work: impl FnMut(I) -> T) -> f64 {
    let mut samples = Vec::new();
    let mut spent = 0.0;
    while samples.len() < MIN_RUNS || (spent < SETTLE_MS && samples.len() < MAX_RUNS) {
        let input = prepare();
        let started = Instant::now();
        let output = work(input);
        let elapsed = ms(started);
        drop(output);
        spent += elapsed;
        samples.push(elapsed);
    }
    median(samples)
}

/// A burst of typing: the core refuses an empty range, so the edit replaces
/// one character with typed text plus that character.
fn typing(document: &DocxDocument, paragraph: usize) -> DocxTransaction {
    let paragraph = &document.descriptor().paragraphs[paragraph];
    let kept: String = paragraph.text.chars().skip(3).take(1).collect();
    DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: false,
        author: None,
        date: None,
        edits: vec![DocxOperation::ReplaceTextRange {
            anchor: paragraph.anchor.clone(),
            start: 3,
            end: 4,
            expected_text: kept.clone(),
            text: format!("typed {kept}"),
        }],
    }
}

fn measure(name: &str, bytes: &[u8]) -> Value {
    let open_ms = settled(
        || bytes.to_vec(),
        |source| DocxDocument::open(source).unwrap(),
    );
    let document = DocxDocument::open(bytes.to_vec()).unwrap();
    let descriptor = document.descriptor();
    let descriptor_json_bytes = serde_json::to_vec(descriptor).unwrap().len();

    // A body paragraph near the middle with enough text to type into.
    let typable: Vec<usize> = descriptor
        .paragraphs
        .iter()
        .enumerate()
        .filter(|(_, paragraph)| {
            paragraph.anchor.part == MAIN_PART
                && !paragraph.in_table
                && paragraph.text.chars().count() > 40
        })
        .map(|(index, _)| index)
        .collect();
    let target = typable[typable.len() / 2];
    let target_id = descriptor.paragraphs[target].anchor.paragraph_id.clone();

    let apply_ms = settled(
        || typing(&document, target),
        |transaction| document.apply(&transaction).unwrap(),
    );

    // Each edit applied to the previous output: how a live session advances.
    let mut current = DocxDocument::open(bytes.to_vec()).unwrap();
    let mut chain = Vec::new();
    for _ in 0..CHAINED_EDITS {
        let paragraph = current
            .descriptor()
            .paragraphs
            .iter()
            .position(|paragraph| {
                paragraph.anchor.part == MAIN_PART && paragraph.anchor.paragraph_id == target_id
            })
            .unwrap_or(target);
        let transaction = typing(&current, paragraph);
        let started = Instant::now();
        let (output, _receipt) = current.apply(&transaction).unwrap();
        chain.push(ms(started));
        current = output;
    }

    json!({
        "document": name,
        "fileBytes": bytes.len(),
        "paragraphs": descriptor.structure.paragraph_count,
        "runs": descriptor.structure.run_count,
        "tables": descriptor.structure.table_count,
        "openP50Ms": open_ms,
        "applyTypingP50Ms": apply_ms,
        "chainedEdits": CHAINED_EDITS,
        "chainedEditsTotalMs": chain.iter().sum::<f64>(),
        "descriptorJsonBytes": descriptor_json_bytes,
    })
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
    let mut table = format!(
        "| Document | Bytes | Paragraphs | Open | One typing edit (`apply`) | {CHAINED_EDITS} edits in a row | Descriptor as JSON |\n|---|---:|---:|---:|---:|---:|---:|\n"
    );
    for row in report {
        table.push_str(&format!(
            "| {} | {} | {} | {:.1} ms | {:.1} ms | {} ms | {} bytes |\n",
            row["document"].as_str().unwrap(),
            grouped(row["fileBytes"].as_u64().unwrap()),
            grouped(row["paragraphs"].as_u64().unwrap()),
            row["openP50Ms"].as_f64().unwrap(),
            row["applyTypingP50Ms"].as_f64().unwrap(),
            grouped(row["chainedEditsTotalMs"].as_f64().unwrap().round() as u64),
            grouped(row["descriptorJsonBytes"].as_u64().unwrap()),
        ));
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
            for (paged, suffix) in [(false, ""), (true, "-paged")] {
                let path = directory.join(format!("memo-{pages}p{suffix}.docx"));
                std::fs::write(&path, memo::memo(pages, paged)).unwrap();
                println!("{}", path.display());
            }
        }
        return;
    }
    let as_json = arguments.iter().any(|argument| argument == "--json");
    arguments.retain(|argument| argument != "--json");
    let report: Vec<Value> = if arguments.is_empty() {
        MEMO_PAGES
            .iter()
            .map(|&pages| measure(&format!("memo, {pages} pages"), &memo::memo(pages, false)))
            .collect()
    } else {
        arguments
            .iter()
            .map(|path| {
                let name = std::path::Path::new(path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy();
                measure(&name, &std::fs::read(path).unwrap())
            })
            .collect()
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        print!("{}", table(&report));
    }
}
