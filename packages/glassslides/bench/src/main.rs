//! What GlassSlides' core costs to open a deck and draw its slides. Public
//! API only; build in release.
//!
//! ```sh
//! cargo run --release --locked --manifest-path bench/Cargo.toml
//! cargo run --release --locked --manifest-path bench/Cargo.toml -- deck.pptx
//! ```
//!
//! With no arguments it measures two SDK fixtures (`report.pptx`,
//! `large-deck.pptx`) and a generated photo deck, and prints the table in
//! `docs/performance.md`. With paths it measures those files. `--json`
//! prints raw samples.

use std::time::Instant;

use glassslides_core::{
    SlidesCreateSlide, SlidesDocument, SlidesImageSpec, SlidesOperation, SlidesTransaction,
};
use serde_json::{json, Value};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../crates/glassslides-core/fixtures/slides"
);
/// The generated photo deck: a stand-in for a picture-heavy deck of about
/// 25 MB, the size at which reopening a deck per slide change is felt.
const PHOTO_SLIDES: usize = 30;
const PHOTOS: usize = 12;
/// Noise does not compress, so an 840 px square RGB PNG is about 2 MiB.
const PHOTO_EDGE_PX: u32 = 840;
/// What the agent tools and the reader's full view ask for.
const AGENT_PNG_PX: u32 = 320;
const FULL_PNG_PX: u32 = 1920;
/// An open is timed at least `MIN_RUNS` times and for `SETTLE_MS`: a
/// millisecond cost sampled a handful of times as the process starts reads
/// up to twice its settled value.
const MIN_RUNS: usize = 5;
const MAX_RUNS: usize = 200;
const SETTLE_MS: f64 = 100.0;

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn largest(values: &[f64]) -> f64 {
    values.iter().copied().fold(0.0, f64::max)
}

/// Incompressible pixels from a xorshift generator: equal seeds give equal
/// bytes.
fn noise_png(seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let pixels = image::RgbImage::from_fn(PHOTO_EDGE_PX, PHOTO_EDGE_PX, |_, _| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let [red, green, blue, ..] = state.to_le_bytes();
        image::Rgb([red, green, blue])
    });
    let mut png = Vec::new();
    pixels
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

fn photo_deck() -> Vec<u8> {
    let slides: Vec<SlidesCreateSlide> = (1..=PHOTO_SLIDES)
        .map(|slide| SlidesCreateSlide {
            title: format!("Segment review {slide}"),
            bullets: vec![
                "Revenue growth held through the quarter".to_string(),
                "Operating leverage improved on stable pricing".to_string(),
                "Free cash conversion stayed above guidance".to_string(),
            ],
            notes: Vec::new(),
        })
        .collect();
    let deck = SlidesDocument::create(&slides).unwrap();
    let edits = deck.descriptor().slides[..PHOTOS]
        .iter()
        .enumerate()
        .map(|(index, slide)| SlidesOperation::InsertImage {
            part: slide.part.clone(),
            rect: None,
            image: SlidesImageSpec {
                bytes: noise_png(index as u64 + 1),
                alt_text: format!("Photo {}", index + 1),
            },
        })
        .collect();
    let (deck, _receipt) = deck
        .apply(&SlidesTransaction {
            base_revision: deck.revision().clone(),
            actor: None,
            edits,
        })
        .unwrap();
    deck.source_bytes().to_vec()
}

fn measure(name: &str, bytes: &[u8]) -> Value {
    // Copying the source and dropping the opened deck are not timed.
    let mut opens = Vec::new();
    let mut spent = 0.0;
    while opens.len() < MIN_RUNS || (spent < SETTLE_MS && opens.len() < MAX_RUNS) {
        let source = bytes.to_vec();
        let started = Instant::now();
        let document = SlidesDocument::open(source).unwrap();
        opens.push(ms(started));
        spent += opens[opens.len() - 1];
        drop(document);
    }
    let document = SlidesDocument::open(bytes.to_vec()).unwrap();
    let slides = document.descriptor().slides.len();
    let descriptor_json_bytes = serde_json::to_vec(document.descriptor()).unwrap().len();

    // The first render of the process also loads the bundled faces; keep it
    // out of the samples, or it is half of a two-slide deck's, and report it
    // apart.
    let started = Instant::now();
    std::hint::black_box(document.render_png(0, AGENT_PNG_PX).unwrap());
    let warm_up_ms = ms(started);
    let (mut svg_ms, mut svg_bytes) = (Vec::new(), 0);
    for slide in 0..slides.min(12) {
        let started = Instant::now();
        let render = document.render(slide).unwrap();
        svg_ms.push(ms(started));
        svg_bytes = svg_bytes.max(render.svg.len());
    }
    let png = |width: u32, count: usize| {
        let mut samples = Vec::new();
        for slide in 0..slides.min(count) {
            let started = Instant::now();
            std::hint::black_box(document.render_png(slide, width).unwrap());
            samples.push(ms(started));
        }
        median(samples)
    };

    json!({
        "deck": name,
        "fileBytes": bytes.len(),
        "slides": slides,
        "openP50Ms": median(opens),
        "warmUpRenderMs": warm_up_ms,
        "svgP50Ms": median(svg_ms.clone()),
        "svgMaxMs": largest(&svg_ms),
        "largestSvgBytes": svg_bytes,
        "descriptorJsonBytes": descriptor_json_bytes,
        "agentPngP50Ms": png(AGENT_PNG_PX, 40),
        "fullPngP50Ms": png(FULL_PNG_PX, 6),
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
    let mut table = String::from(
        "| Deck | Bytes | Slides | Open | Draw one slide as SVG (p50 / max) | Largest SVG | Descriptor as JSON | 320 px PNG | 1,920 px PNG |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    let number = |row: &Value, key: &str| row[key].as_f64().unwrap();
    for row in report {
        table.push_str(&format!(
            "| {} | {} | {} | {:.1} ms | {:.2} / {:.2} ms | {} bytes | {} bytes | {:.1} ms | {:.1} ms |\n",
            row["deck"].as_str().unwrap(),
            grouped(row["fileBytes"].as_u64().unwrap()),
            row["slides"],
            number(row, "openP50Ms"),
            number(row, "svgP50Ms"),
            number(row, "svgMaxMs"),
            grouped(row["largestSvgBytes"].as_u64().unwrap()),
            grouped(row["descriptorJsonBytes"].as_u64().unwrap()),
            number(row, "agentPngP50Ms"),
            number(row, "fullPngP50Ms"),
        ));
    }
    // Only the first deck's warm-up is the process's first render.
    if let Some(first) = report.first() {
        table.push_str(&format!(
            "\nThe first render of the process, which loads the bundled faces ({}, 320 px PNG): {:.1} ms.\n",
            first["deck"].as_str().unwrap(),
            number(first, "warmUpRenderMs"),
        ));
    }
    table
}

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let as_json = arguments.iter().any(|argument| argument == "--json");
    arguments.retain(|argument| argument != "--json");
    let report: Vec<Value> = if arguments.is_empty() {
        let fixture = |name: &str| std::fs::read(format!("{FIXTURES}/{name}")).unwrap();
        vec![
            measure("`report.pptx` fixture", &fixture("report.pptx")),
            measure("`large-deck.pptx` fixture", &fixture("large-deck.pptx")),
            measure("generated photo deck", &photo_deck()),
        ]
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
