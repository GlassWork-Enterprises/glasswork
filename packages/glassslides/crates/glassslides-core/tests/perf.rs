//! What opening, describing, rendering, searching and editing a deck cost,
//! and how each cost grows with the deck and the transaction. Measured per
//! the speed doctrine before anything is optimised (S25).
//!
//! `costs_keep_their_growth_class` runs in every `cargo test`. Its bounds are
//! regression guards, not targets. Each guard divides one timing by another
//! taken in the same run, so it holds on any machine and in debug builds.
//! Most time the same operation on an input and on a 4x larger one, and fail
//! only when a cost changes growth class. A cost linear in its input may grow
//! at most 8x, the geometric midpoint of linear (4x) and quadratic (16x). A
//! cost that should not depend on deck size may grow at most 2x, the midpoint
//! of flat (1x) and linear (4x). Two (S27) time an apply against opening the
//! same deck, bounded in opens: one more reopen per edit leaves the growth
//! class alone, so only a same-deck reference sees it. Each guard keeps the
//! fastest of up to three interleaved rounds and stops at the first round
//! that fits. A guard whose first small sample is under the 10 ms noise floor
//! is not judged at all; once judged, it passes only by fitting its bound.
//!
//! `record_costs` prints the absolute numbers behind
//! docs/evidence/2026-09-28-glassslides-costs.md and asserts nothing
//! about time. Record in release:
//! `cargo test --locked --release -p glassslides-core --test perf -- --ignored --nocapture`

use glass_opc::{save_patched, Package, PackageLimits, PartPatches};
use glassslides_core::{
    SlideFaceEmbedding, SlidesCreateSlide, SlidesDocument, SlidesOperation, SlidesTransaction,
};
use serde_json::{json, Value};
use std::hint::black_box;
use std::time::{Duration, Instant};

const REPORT: &[u8] = include_bytes!("../fixtures/slides/report.pptx");
const FIXTURE: PackageLimits = PackageLimits {
    max_source_bytes: usize::MAX,
    max_parts: usize::MAX,
    max_part_bytes: usize::MAX,
    max_expanded_bytes: usize::MAX,
};
const SLIDE_RELATIONSHIP: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
const SLIDE_TYPE: &str = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const NOTES_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";

const NOISE_FLOOR: Duration = Duration::from_millis(10);
/// What a one-edit transaction may cost in opens of the same deck. S27
/// measured 1.30-1.34 (1.24-1.36 in debug under load): the package inflate
/// and one reopen, of the saved output, which also verifies the edit.
/// Verifying it on a reopen of its own instead cost 2.38-2.39, and the code
/// before S27, which reopened the deck twice more per edit, 3.64-3.66. The
/// bound sits at about the geometric midpoint of the first two. Numbers:
/// docs/evidence/2026-09-28-glassslides-cost-reduction.md.
const ONE_EDIT_IN_OPENS: f64 = 1.8;
/// What each edit of a 20-edit transaction may cost in opens: about the
/// geometric midpoint of the 1.10-1.19 S27 measured (one reopen per edit;
/// once 1.39, in debug under load) and the 2.32-2.34 of the code before it
/// (two reopens and two re-zips per edit).
const EACH_OF_20_EDITS_IN_OPENS: f64 = 1.6;
/// Growth allowed when the input grows 4x.
const LINEAR: f64 = 8.0;
const FLAT: f64 = 2.0;
/// Opens and renders timed together, so that one sample clears the noise
/// floor in a release build on the machine the evidence was measured on.
const OPENS: usize = 4;
const RENDERS: usize = 50;
/// Matches nothing, so every search scans the whole deck.
const NO_MATCH: &str = "no shape says this";

fn replace_once(haystack: &str, from: &str, to: &str) -> String {
    assert!(
        haystack.contains(from),
        "report.pptx no longer contains {from}"
    );
    haystack.replacen(from, to, 1)
}

/// report.pptx with its two slides cloned, alternating, into `slides`
/// slides, each with its own notes part. The first `images` clones of slide 1
/// show their own ~2 MiB noise PNG instead of the fixture's 77-byte one.
fn deck(slides: usize, images: usize) -> Vec<u8> {
    let package = Package::open(REPORT, FIXTURE).unwrap();
    let part = |name: &str| package.xml(name).unwrap().to_owned();
    let mut patches = PartPatches::new();
    let (mut ids, mut relationships, mut overrides) = (String::new(), String::new(), String::new());
    for index in 0..slides {
        let (n, from) = (index + 1, index % 2 + 1);
        ids.push_str(&format!(
            r#"<p:sldId id="{}" r:id="perf{n}"/>"#,
            256 + index
        ));
        relationships.push_str(&format!(
            r#"<Relationship Id="perf{n}" Type="{SLIDE_RELATIONSHIP}" Target="slides/slide{n}.xml"/>"#
        ));
        let mut slide_rels = replace_once(
            &part(&format!("ppt/slides/_rels/slide{from}.xml.rels")),
            &format!("notesSlide{from}.xml"),
            &format!("notesSlide{n}.xml"),
        );
        if from == 1 && index / 2 < images {
            slide_rels = replace_once(
                &slide_rels,
                "media/image1.png",
                &format!("media/perf{n}.png"),
            );
            patches.insert(format!("ppt/media/perf{n}.png"), Some(noise_png(n as u64)));
        }
        let notes_rels = replace_once(
            &part(&format!("ppt/notesSlides/_rels/notesSlide{from}.xml.rels")),
            &format!("slides/slide{from}.xml"),
            &format!("slides/slide{n}.xml"),
        );
        for (name, xml) in [
            (
                format!("ppt/slides/slide{n}.xml"),
                part(&format!("ppt/slides/slide{from}.xml")),
            ),
            (format!("ppt/slides/_rels/slide{n}.xml.rels"), slide_rels),
            (
                format!("ppt/notesSlides/notesSlide{n}.xml"),
                part(&format!("ppt/notesSlides/notesSlide{from}.xml")),
            ),
            (
                format!("ppt/notesSlides/_rels/notesSlide{n}.xml.rels"),
                notes_rels,
            ),
        ] {
            patches.insert(name, Some(xml.into_bytes()));
        }
        if n > 2 {
            overrides.push_str(&format!(
                r#"<Override PartName="/ppt/slides/slide{n}.xml" ContentType="{SLIDE_TYPE}"/><Override PartName="/ppt/notesSlides/notesSlide{n}.xml" ContentType="{NOTES_TYPE}"/>"#
            ));
        }
    }
    let presentation = replace_once(
        &part("ppt/presentation.xml"),
        r#"<p:sldId id="256" r:id="rId7"/><p:sldId id="257" r:id="rId9"/>"#,
        &ids,
    );
    let mut presentation_rels = part("ppt/_rels/presentation.xml.rels");
    for (id, n) in [("rId7", 1), ("rId9", 2)] {
        presentation_rels = replace_once(
            &presentation_rels,
            &format!(
                r#"<Relationship Id="{id}" Type="{SLIDE_RELATIONSHIP}" Target="slides/slide{n}.xml"/>"#
            ),
            "",
        );
    }
    presentation_rels = replace_once(
        &presentation_rels,
        "</Relationships>",
        &format!("{relationships}</Relationships>"),
    );
    let content_types = replace_once(
        &part("[Content_Types].xml"),
        "</Types>",
        &format!("{overrides}</Types>"),
    );
    for (name, xml) in [
        ("ppt/presentation.xml", presentation),
        ("ppt/_rels/presentation.xml.rels", presentation_rels),
        ("[Content_Types].xml", content_types),
    ] {
        patches.insert(name.into(), Some(xml.into_bytes()));
    }
    save_patched(REPORT, &patches).unwrap()
}

/// report.pptx with `count` wrapping text boxes added to slide 1, each a
/// 20-word paragraph in a two-inch frame.
fn text_boxes(count: usize) -> Vec<u8> {
    let package = Package::open(REPORT, FIXTURE).unwrap();
    let slide = package.xml("ppt/slides/slide1.xml").unwrap();
    let boxes: String = (0..count)
        .map(|index| {
            format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{}" name="Box {index}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="457200"/><a:ext cx="1828800" cy="1828800"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="1200"/><a:t>Revenue grew in every region this quarter as new contracts started and renewals held steady across the largest accounts {index}</a:t></a:r></a:p></p:txBody></p:sp>"#,
                100 + index
            )
        })
        .collect();
    let slide = replace_once(slide, "</p:spTree>", &format!("{boxes}</p:spTree>"));
    save_patched(
        REPORT,
        &PartPatches::from([("ppt/slides/slide1.xml".into(), Some(slide.into_bytes()))]),
    )
    .unwrap()
}

/// An 840x840 RGB PNG of deterministic noise. Noise does not compress, so it
/// stays about 2 MiB, the size of a photo pasted into a deck.
fn noise_png(seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let pixels = image::RgbImage::from_fn(840, 840, |_, _| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let [r, g, b, ..] = state.to_le_bytes();
        image::Rgb([r, g, b])
    });
    let mut png = Vec::new();
    pixels
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

fn open(bytes: &[u8]) -> SlidesDocument {
    SlidesDocument::open(bytes.to_vec()).unwrap()
}

/// Retitle the first `count` slides: one text edit per slide, each a real
/// change, so every operation pays the full apply-and-reopen path.
fn retitle(document: &SlidesDocument, count: usize) -> SlidesTransaction {
    let edits = document.descriptor().slides[..count]
        .iter()
        .enumerate()
        .map(|(index, slide)| {
            let title = slide
                .shapes
                .iter()
                .find(|shape| {
                    shape
                        .placeholder
                        .as_deref()
                        .is_some_and(|placeholder| placeholder.starts_with("title:"))
                        && shape.editable_text
                })
                .expect("every cloned slide has an editable title");
            SlidesOperation::SetText {
                anchor: title.anchor.clone(),
                text: format!("Retitled {index}"),
            }
        })
        .collect();
    SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: None,
        edits,
    }
}

fn apply(document: &SlidesDocument, transaction: &SlidesTransaction) {
    let (_, receipt) = document.apply(transaction).unwrap();
    assert!(receipt.verification.passed, "the edit must change the deck");
}

/// How long `work` takes to run `times` times in a row.
fn time<T>(times: usize, mut work: impl FnMut() -> T) -> Duration {
    let started = Instant::now();
    for _ in 0..times {
        black_box(work());
    }
    started.elapsed()
}

/// `large` may cost at most `bound` times `small`: the same work on a 4x
/// larger input, or an apply against opening the same deck.
fn guard(
    what: &str,
    bound: f64,
    mut small: impl FnMut() -> Duration,
    mut large: impl FnMut() -> Duration,
) {
    let (mut fastest_small, mut fastest_large) = (Duration::MAX, Duration::MAX);
    for round in 1..=3 {
        fastest_small = fastest_small.min(small());
        fastest_large = fastest_large.min(large());
        let growth = fastest_large.as_secs_f64() / fastest_small.as_secs_f64();
        eprintln!(
            "{what}: {fastest_small:?} -> {fastest_large:?} = {growth:.2}x (bound {bound}x, round {round})"
        );
        if round == 1 && fastest_small < NOISE_FLOOR {
            eprintln!(
                "{what}: not judged; the small case is under the {NOISE_FLOOR:?} noise floor"
            );
            return;
        }
        if growth <= bound {
            return;
        }
    }
    panic!(
        "{what} grew from {fastest_small:?} to {fastest_large:?}; the regression guard allows {bound}x"
    );
}

/// A guard judged in round 1 cannot pass later by dipping under the floor.
#[test]
#[should_panic(expected = "the regression guard allows")]
fn a_judged_guard_never_becomes_unjudged() {
    let mut small = [Duration::from_millis(20), Duration::from_millis(5)].into_iter();
    guard(
        "synthetic",
        FLAT,
        || small.next().unwrap_or(Duration::from_millis(5)),
        || Duration::from_millis(100),
    );
}

#[test]
fn costs_keep_their_growth_class() {
    let (bytes_25, bytes_100) = (deck(25, 0), deck(100, 0));
    guard(
        "open 25 -> 100 slides",
        LINEAR,
        || time(OPENS, || open(&bytes_25)),
        || time(OPENS, || open(&bytes_100)),
    );
    let (slides_400, slides_1600) = (open(&deck(400, 0)), open(&deck(1_600, 0)));
    // Rendering one slide must not touch the rest of the deck. A debug
    // render costs 10-40 ms against 0.4 ms in release, which dilutes any
    // whole-deck cost, so the step is 400 -> 1600 slides. There, inflating
    // the package on every render fails the guard in debug and in release.
    // A cheaper deck-sized read, such as the zip central directory, passes
    // in debug and is borderline in release; see the evidence file.
    guard(
        "render slide 1 of 400 -> 1600 slides",
        FLAT,
        || time(RENDERS, || slides_400.render(0).unwrap()),
        || time(RENDERS, || slides_1600.render(0).unwrap()),
    );
    // Inflating the package once per slide inside apply grew 6.9-9.0x at
    // 25 -> 100 slides, too close to the 8x bound under load, so one edit
    // steps 100 -> 400 slides.
    let slides_100 = open(&bytes_100);
    let (edit_100, edit_400) = (retitle(&slides_100, 1), retitle(&slides_400, 1));
    guard(
        "apply one edit to 100 -> 400 slides",
        LINEAR,
        || time(1, || apply(&slides_100, &edit_100)),
        || time(1, || apply(&slides_400, &edit_400)),
    );
    // Text layout is linear in the text on the slide: 250 -> 1000 wrapping
    // text boxes.
    let (boxes_250, boxes_1000) = (open(&text_boxes(250)), open(&text_boxes(1_000)));
    guard(
        "render a slide of 250 -> 1000 wrapping text boxes",
        LINEAR,
        || time(1, || boxes_250.render(0).unwrap()),
        || time(1, || boxes_1000.render(0).unwrap()),
    );
    // One edit reopens the deck once (S27): the saved output, which also
    // verifies it. See
    // docs/evidence/2026-09-28-glassslides-cost-reduction.md.
    guard(
        "apply one edit to 100 slides, against opening them",
        ONE_EDIT_IN_OPENS,
        || time(OPENS, || open(&bytes_100)),
        || time(OPENS, || apply(&slides_100, &edit_100)),
    );
    let slides_25 = open(&bytes_25);
    let (few, many) = (retitle(&slides_25, 5), retitle(&slides_25, 20));
    // Every edit but the last reopens the patched deck once, and the last
    // is verified on the saved output.
    guard(
        "apply 20 edits to 25 slides, against 20 opens",
        EACH_OF_20_EDITS_IN_OPENS,
        || time(20, || open(&bytes_25)),
        || time(1, || apply(&slides_25, &many)),
    );
    guard(
        "apply 5 -> 20 edits to 25 slides",
        LINEAR,
        || time(1, || apply(&slides_25, &few)),
        || time(1, || apply(&slides_25, &many)),
    );
}

/// Milliseconds: the fastest and the median of `rounds` runs.
fn millis(rounds: usize, mut work: impl FnMut() -> Duration) -> Value {
    let mut samples: Vec<f64> = (0..rounds).map(|_| work().as_secs_f64() * 1000.0).collect();
    samples.sort_by(f64::total_cmp);
    json!({ "min": samples[0], "median": samples[rounds / 2] })
}

fn record(label: &str, bytes: &[u8], rounds: usize) {
    let document = open(bytes);
    let descriptor = document.descriptor();
    let shapes: usize = descriptor
        .slides
        .iter()
        .map(|slide| slide.shapes.len())
        .sum();
    let previews: Vec<usize> = descriptor
        .slides
        .iter()
        .flat_map(|slide| &slide.shapes)
        .filter_map(|shape| shape.image_data_url.as_ref())
        .map(String::len)
        .collect();
    let render = document.render(0).unwrap();
    let font_css = render.svg.find("<style>").zip(render.svg.find("</style>"));
    let (start, end) = font_css.expect("the SVG embeds its font faces");
    let referenced = document
        .render_with(0, SlideFaceEmbedding::Referenced)
        .unwrap();
    let edit = retitle(&document, 1);
    let line = json!({
        "deck": label,
        "slides": descriptor.slides.len(),
        "shapes": shapes,
        "parts": descriptor.part_count,
        "source_bytes": bytes.len(),
        "open_ms": millis(rounds, || time(1, || open(bytes))),
        "describe_ms": millis(rounds, || time(1, || serde_json::to_vec(descriptor).unwrap())),
        "descriptor_json_bytes": serde_json::to_vec(descriptor).unwrap().len(),
        "image_previews": previews.len(),
        "image_data_url_bytes": previews.iter().sum::<usize>(),
        "plain_text_ms": millis(rounds, || time(1, || document.plain_text().unwrap())),
        "render_svg_ms": millis(rounds, || time(1, || document.render(0).unwrap())),
        "svg_bytes": render.svg.len(),
        "svg_font_css_bytes": end + "</style>".len() - start,
        "render_json_bytes": serde_json::to_vec(&render).unwrap().len(),
        "render_referenced_json_bytes": serde_json::to_vec(&referenced).unwrap().len(),
        "render_png_1280_ms": millis(rounds, || time(1, || document.render_png(0, 1280).unwrap())),
        "png_1280_bytes": document.render_png(0, 1280).unwrap().len(),
        "search_full_scan_ms": millis(rounds, || time(1, || document.search(NO_MATCH, 200))),
        "apply_one_edit_ms": millis(rounds, || time(1, || apply(&document, &edit))),
    });
    println!("GLASSSLIDES_COST {line}");
}

#[test]
#[ignore = "records absolute costs for the evidence file; run it in release with --ignored --nocapture"]
fn record_costs() {
    record("report.pptx", REPORT, 5);
    for slides in [10, 100, 400] {
        record(&format!("generated-{slides}"), &deck(slides, 0), 5);
    }
    record("generated-2000", &deck(2_000, 0), 3);
    record("generated-10-with-5-images", &deck(10, 5), 5);
    // Near the 128 MiB source limit; past the 16 MiB eager cache budget,
    // images load only when their slide is rendered.
    record("generated-100-with-50-images", &deck(100, 50), 3);
    let document = open(&deck(100, 0));
    for edits in [1, 10, 25, 50, 100] {
        let transaction = retitle(&document, edits);
        let line = json!({
            "deck": "generated-100",
            "edits": edits,
            "apply_ms": millis(3, || time(1, || apply(&document, &transaction))),
        });
        println!("GLASSSLIDES_COST {line}");
    }
    // Creation fills every slide's title, body and notes in one transaction,
    // so 32 slides is a 96-edit apply.
    let spec: Vec<_> = (1..=32)
        .map(|index| SlidesCreateSlide {
            title: format!("Slide {index}"),
            bullets: vec!["Revenue increased 12%".into()],
            notes: vec!["Speaker notes".into()],
        })
        .collect();
    let line = json!({
        "deck": "created-32",
        "create_ms": millis(3, || time(1, || SlidesDocument::create(&spec).unwrap())),
    });
    println!("GLASSSLIDES_COST {line}");
}
