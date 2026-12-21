//! The native PowerPoint validation bundle, built in memory.
//!
//! Engine-verified outputs (each reopened and independently replayed by the
//! core) plus the untouched sources, each with the observation PowerPoint
//! should give. The PowerPoint half of the validation is machine-gated:
//! `docs/native-powerpoint.md` repeats every observation in its table and
//! records every native check as NOT RUN until it actually runs.
//!
//! Shared by the `native_bundle` example, which writes the files and
//! `source-manifest.json`, and by `tests/bundle_fresh.rs`, which fails when
//! the committed bundle differs from what this builds.

use glassslides_core::{
    SlideRect, SlidesAnchor, SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionScope,
    SlidesChartKind, SlidesChartSeries, SlidesChartSpec, SlidesCreateSlide, SlidesDocument,
    SlidesEditReceipt, SlidesImageSpec, SlidesOperation, SlidesPreservationReport,
    SlidesPresetGeometry, SlidesTextAlignment, SlidesTransaction, SlidesZOrder,
};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;

/// One bundle file, and what PowerPoint should show when it opens it.
pub struct BundleFile {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub expected: &'static str,
    pub edit: Option<BundleEdit>,
}

/// How an edited bundle file was made: the bundle file it was edited from,
/// and the preservation report of each transaction's receipt, in order.
/// `scripts/interop-check.py` compares them with the two packages' entries.
#[derive(serde::Serialize)]
pub struct BundleEdit {
    pub base: &'static str,
    pub preservation: Vec<SlidesPreservationReport>,
}

/// One `source-manifest.json` entry, in field order.
#[derive(serde::Serialize)]
struct ManifestEntry<'a> {
    file: &'a str,
    sha256: String,
    expected: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    edit: Option<&'a BundleEdit>,
}

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The committed bundle, `packages/glassslides/native-powerpoint/bundle`.
pub fn repository_bundle() -> PathBuf {
    crate_root().join("../../native-powerpoint/bundle")
}

/// `source-manifest.json`: each file's name, SHA-256 and expected
/// observation, in bundle order.
pub fn manifest_json(files: &[BundleFile]) -> String {
    use sha2::{Digest, Sha256};
    let entries: Vec<_> = files
        .iter()
        .map(|file| ManifestEntry {
            file: file.name,
            sha256: format!("{:x}", Sha256::digest(&file.bytes)),
            expected: file.expected,
            edit: file.edit.as_ref(),
        })
        .collect();
    serde_json::to_string_pretty(&entries).unwrap() + "\n"
}

fn file(name: &'static str, bytes: &[u8], expected: &'static str) -> BundleFile {
    BundleFile {
        name,
        bytes: bytes.to_vec(),
        expected,
        edit: None,
    }
}

/// An engine output: `base` changed by `receipts`' transactions, in order.
fn edited(
    name: &'static str,
    bytes: &[u8],
    expected: &'static str,
    base: &'static str,
    receipts: &[&SlidesEditReceipt],
) -> BundleFile {
    BundleFile {
        edit: Some(BundleEdit {
            base,
            preservation: receipts
                .iter()
                .map(|receipt| receipt.preservation.clone())
                .collect(),
        }),
        ..file(name, bytes, expected)
    }
}

fn transaction(document: &SlidesDocument, edits: Vec<SlidesOperation>) -> SlidesTransaction {
    SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("native bundle".into()),
        edits,
    }
}

/// A `width` by `height` picture whose left half is `left` and right half
/// `right`, encoded as `format`. The encoders are deterministic, so the
/// bundle regenerates byte for byte.
fn picture(
    width: u32,
    height: u32,
    left: [u8; 3],
    right: [u8; 3],
    format: image::ImageFormat,
) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, _| {
        image::Rgb(if x < width / 2 { left } else { right })
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

/// One package part's text.
fn part_text(package: &[u8], part: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    let mut text = String::new();
    archive
        .by_name(part)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// `report` with no notes at all: its notes slides, notes master and the
/// master's theme removed, with every relationship and override naming
/// them. A deck with no notes master, which neither corpus deck is. Written
/// through glass-opc's `save_patched`, which copies untouched entries raw and
/// stamps patched ones with a fixed time, so the bytes regenerate exactly.
fn without_notes(report: &[u8]) -> Vec<u8> {
    const REMOVED: [&str; 3] = [
        "ppt/notesSlides/",
        "ppt/notesMasters/",
        "ppt/theme/theme2.xml",
    ];
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(report)).unwrap();
    let mut patches = glass_opc::PartPatches::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        if REMOVED.iter().any(|removed| name.starts_with(removed)) {
            patches.insert(name, None);
            continue;
        }
        if !(name.ends_with(".rels") || name == "[Content_Types].xml") {
            continue;
        }
        // Drop each Relationship or Override tag naming a removed part.
        let mut xml = String::new();
        entry.read_to_string(&mut xml).unwrap();
        let mut kept = String::new();
        let mut rest = xml.as_str();
        while let Some(start) = rest.find('<') {
            let end = start + rest[start..].find('>').unwrap() + 1;
            let tag = &rest[start..end];
            kept.push_str(&rest[..start]);
            let names_removed = ["notesSlide", "notesMaster", "theme2.xml"]
                .iter()
                .any(|name| tag.contains(name));
            if !(names_removed
                && (tag.starts_with("<Relationship ") || tag.starts_with("<Override ")))
            {
                kept.push_str(tag);
            }
            rest = &rest[end..];
        }
        kept.push_str(rest);
        if kept != xml {
            patches.insert(name, Some(kept.into_bytes()));
        }
    }
    glass_opc::save_patched(report, &patches).unwrap()
}

/// What GlassSlides reads of each comment on a deck's first slide: author,
/// text and state, then each reply's author and text.
fn comment_threads(deck: &[u8]) -> Vec<String> {
    let document = SlidesDocument::open(deck.to_vec()).unwrap();
    let author = |name: &Option<String>| name.clone().unwrap_or_default();
    document.descriptor().slides[0]
        .comments
        .iter()
        .map(|comment| {
            let mut thread = format!(
                "{}: {} {:?}",
                author(&comment.author),
                comment.text,
                comment.status
            );
            for reply in &comment.replies {
                thread += &format!(" / {}: {}", author(&reply.author), reply.text);
            }
            thread
        })
        .collect()
}

/// Every bundle file, in the order the example writes them.
pub fn all() -> Vec<BundleFile> {
    let root = crate_root();
    let fixtures = root.join("fixtures/slides");
    let mut files = Vec::new();
    let slide_1 = "ppt/slides/slide1.xml";

    let report = std::fs::read(fixtures.join("report.pptx")).unwrap();
    let reordered = std::fs::read(fixtures.join("reordered.pptx")).unwrap();
    let template = std::fs::read(root.join("assets/template.pptx")).unwrap();
    files.push(file(
        "source-report.pptx",
        &report,
        "The untouched source deck: title/body text, rounded shape, embedded \
        PNG, a two-by-two table, hyperlink, speaker notes. No repair prompt.",
    ));
    files.push(file(
        "source-reordered.pptx",
        &reordered,
        "Same content with presentation order reversed from ZIP order. Slides \
        appear in presentation order.",
    ));
    files.push(file(
        "source-template.pptx",
        &template,
        "The creation template (`glassslides-core/assets/template.pptx`): a \
        16:9 slide. Every layout's title, body, date, footer and slide-number \
        placeholder sits on the slide (View > Slide Master).",
    ));

    let document = SlidesDocument::open(report.clone()).unwrap();
    let title_anchor: SlidesAnchor = document.descriptor().slides[0].shapes[0].anchor.clone();

    // One output per supported operation kind.
    let (text_edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetText {
                anchor: title_anchor.clone(),
                text: "Native validation title".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-text.pptx",
        text_edited.source_bytes(),
        "Slide 1 title reads “Native validation title”; first paragraph/run \
        formatting kept.",
        "source-report.pptx",
        &[&receipt],
    ));

    let (font_edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetFontSize {
                anchor: title_anchor.clone(),
                font_size: 32.25,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-font-size.pptx",
        font_edited.source_bytes(),
        "Slide 1 title is 32.25 pt; text, other formatting and slide objects \
        are unchanged.",
        "source-report.pptx",
        &[&receipt],
    ));

    let document = SlidesDocument::open(report.clone()).unwrap();
    let rect = document.shape(&title_anchor).unwrap().rect.unwrap();
    let moved = SlideRect {
        x: rect.x + 36.0,
        y: rect.y + 18.0,
        width: rect.width,
        height: rect.height,
        rotation: rect.rotation,
    };
    let (geometry_edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetGeometry {
                anchor: title_anchor.clone(),
                rect: moved,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-geometry.pptx",
        geometry_edited.source_bytes(),
        "Slide 1 title shifted right/down; no overlap repair.",
        "source-report.pptx",
        &[&receipt],
    ));

    let document = SlidesDocument::open(report.clone()).unwrap();
    let slide_part = document.descriptor().slides[0].part.clone();
    let (notes_edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetNotes {
                part: slide_part.clone(),
                text: "Native validation note. Review in PowerPoint.".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-notes.pptx",
        notes_edited.source_bytes(),
        "Slide 1 speaker notes read “Native validation note. Review in \
        PowerPoint.”",
        "source-report.pptx",
        &[&receipt],
    ));

    let document = SlidesDocument::open(report.clone()).unwrap();
    let layout_part = document.descriptor().layouts[0].part.clone();
    let (layout_edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetLayout {
                part: slide_part.clone(),
                layout_part,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-layout.pptx",
        layout_edited.source_bytes(),
        "Slide 1 bound to the deck's first layout; placeholders intact.",
        "source-report.pptx",
        &[&receipt],
    ));

    // Object deletion: slide 1's rounded rectangle (shape 4).
    let document = SlidesDocument::open(report.clone()).unwrap();
    let (shape_deleted, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::DeleteShape {
                anchor: SlidesAnchor {
                    part: slide_1.into(),
                    shape_id: "4".into(),
                },
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-delete-shape.pptx",
        shape_deleted.source_bytes(),
        "Slide 1 without the blue rounded rectangle “Retained geometry”; its \
        title, bullets and picture are unchanged, and so is slide 2. No repair \
        prompt.",
        "source-report.pptx",
        &[&receipt],
    ));

    // Find and replace through `apply_text_parts`, the path pptx_edit's
    // `replacements` take: slide 1's first bullet, one run, patched in place.
    let slide = part_text(&report, slide_1);
    let replaced = slide.replace(
        "<a:t>Revenue increased 12%</a:t>",
        "<a:t>Revenue increased 15%</a:t>",
    );
    assert_ne!(replaced, slide);
    let (text_replaced, receipt) = document
        .apply_text_parts(BTreeMap::from([(
            slide_1.to_owned(),
            replaced.into_bytes(),
        )]))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-replacement.pptx",
        text_replaced.source_bytes(),
        "Slide 1's first bullet reads “Revenue increased 15%” where it read \
        “Revenue increased 12%”, in the same formatting; everything else is \
        unchanged. No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));

    // Slide structure: delete the first slide (its picture stays in the
    // package, unreferenced), and move the second slide first.
    for (name, operation, expected) in [
        (
            "edited-delete-slide.pptx",
            SlidesOperation::DeleteSlide {
                part: "ppt/slides/slide1.xml".into(),
            },
            "One slide, “Table and link”, with its note “Second note”. The deleted \
            slide's picture stays in the package, unreferenced; record whether \
            PowerPoint drops it on save.",
        ),
        (
            "edited-move-slide.pptx",
            SlidesOperation::MoveSlide {
                part: "ppt/slides/slide2.xml".into(),
                after: None,
            },
            "“Table and link” is slide 1 and “Quarterly results — actual source” \
            slide 2; each keeps its notes.",
        ),
    ] {
        let document = SlidesDocument::open(report.clone()).unwrap();
        let (output, receipt) = document
            .apply(&transaction(&document, vec![operation]))
            .unwrap();
        assert!(receipt.verification.passed);
        files.push(edited(
            name,
            output.source_bytes(),
            expected,
            "source-report.pptx",
            &[&receipt],
        ));
    }

    // Slide insertion: a Title Only slide with notes after slide 1 (its title
    // box comes from report.pptx's master), and a copy of slide 1 after it
    // (the picture is shared, the notes copied).
    for (name, operation, expected) in [
        (
            "edited-insert-slide.pptx",
            SlidesOperation::InsertSlide {
                layout_part: "ppt/slideLayouts/slideLayout6.xml".into(),
                after: Some("ppt/slides/slide1.xml".into()),
                title: Some("Appendix".into()),
                body: Vec::new(),
                notes: Some("Appendix notes".into()),
            },
            "Three slides; slide 2 is a new Title Only slide titled “Appendix” with \
            the note “Appendix notes”. Its title box comes from the deck's master.",
        ),
        (
            "edited-duplicate-slide.pptx",
            SlidesOperation::DuplicateSlide {
                part: "ppt/slides/slide1.xml".into(),
                after: Some("ppt/slides/slide1.xml".into()),
            },
            "Three slides; slides 1 and 2 are both “Quarterly results — actual \
            source” with the same text, picture and note. Editing one leaves the \
            other.",
        ),
    ] {
        let document = SlidesDocument::open(report.clone()).unwrap();
        let (output, receipt) = document
            .apply(&transaction(&document, vec![operation]))
            .unwrap();
        assert!(receipt.verification.passed);
        files.push(edited(
            name,
            output.source_bytes(),
            expected,
            "source-report.pptx",
            &[&receipt],
        ));
    }

    // Born-native creation through the same retained writer.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Native validation deck".into(),
        bullets: vec!["Engine-created slide".into(), "Open in PowerPoint".into()],
        notes: vec!["Created by the GlassSlides core.".into()],
    }])
    .unwrap();
    files.push(file(
        "created.pptx",
        created.source_bytes(),
        "Born-native 16:9 deck: title, two bullets, speaker note. A new slide \
        from any layout places its placeholders on the slide.",
    ));

    // A Title and Content slide inserted into the created deck: both
    // placeholders inherit their boxes from the 16:9 template's master.
    let (inserted, receipt) = created
        .apply(&transaction(
            &created,
            vec![SlidesOperation::InsertSlide {
                layout_part: "ppt/slideLayouts/slideLayout2.xml".into(),
                after: Some("ppt/slides/slide1.xml".into()),
                title: Some("Inserted slide".into()),
                body: vec![
                    "First inserted point".into(),
                    "Second inserted point".into(),
                ],
                notes: Some("Inserted by the GlassSlides core.".into()),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "created-insert-slide.pptx",
        inserted.source_bytes(),
        "`created.pptx` plus a Title and Content slide 2, “Inserted slide”, \
        with two bullets and the note “Inserted by the GlassSlides core.”; \
        both placeholders sit on the slide.",
        "created.pptx",
        &[&receipt],
    ));

    // Layout remapping: a Section Header slide inserted into the created
    // deck, then bound to Title Only, which has no slot for its body. The
    // body keeps the Section Header box as its own transform instead of
    // falling to the master's body box.
    let (sectioned, section_receipt) = created
        .apply(&transaction(
            &created,
            vec![SlidesOperation::InsertSlide {
                layout_part: "ppt/slideLayouts/slideLayout3.xml".into(),
                after: Some("ppt/slides/slide1.xml".into()),
                title: Some("Section slide".into()),
                body: vec!["Section body keeps its box".into()],
                notes: None,
            }],
        ))
        .unwrap();
    assert!(section_receipt.verification.passed);
    let (remapped, receipt) = sectioned
        .apply(&transaction(
            &sectioned,
            vec![SlidesOperation::SetLayout {
                part: "ppt/slides/slide2.xml".into(),
                layout_part: "ppt/slideLayouts/slideLayout6.xml".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt
        .layout_remap
        .iter()
        .any(|entry| !entry.matched && entry.materialized_geometry));
    files.push(edited(
        "created-layout-remap.pptx",
        remapped.source_bytes(),
        "`created.pptx` plus slide 2, “Section slide”, inserted from Section \
        Header and then bound to Title Only. Its body, which Title Only has no \
        slot for, stays in the Section Header body box (56.9, 171.7 pt; 612 × \
        88.6 pt); its title sits in the master's title box. No repair prompt.",
        "created.pptx",
        &[&section_receipt, &receipt],
    ));

    // Reset slide: the created slide's title and body drop their own boxes
    // and follow the 16:9 template master's.
    let (reset, receipt) = created
        .apply(&transaction(
            &created,
            vec![SlidesOperation::ResetPlaceholders {
                part: "ppt/slides/slide1.xml".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "created-reset-slide.pptx",
        reset.source_bytes(),
        "`created.pptx` with slide 1's title and body reset: both follow the \
        master's boxes; the body now starts at 94.5 pt. Text and bullets \
        unchanged. Record whether Home > Reset in PowerPoint leaves it the \
        same.",
        "created.pptx",
        &[&receipt],
    ));

    // Speaker notes added to a slide without them: the Section Header slide
    // inserted above (no notes part) gets one from the template's notes
    // master, and a report.pptx stripped of every notes part and its notes
    // master gets the template's notes master, then notes on both slides,
    // one edited in place by replace_notes_text.
    let (notes_added, receipt) = sectioned
        .apply(&transaction(
            &sectioned,
            vec![SlidesOperation::SetNotes {
                part: "ppt/slides/slide2.xml".into(),
                text: "Notes added to a slide that had none.".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "created-notes-added.pptx",
        notes_added.source_bytes(),
        "`created.pptx` plus a Section Header slide 2, “Section slide”, \
        inserted without notes; `set_notes` then gave it a notes page with the \
        note “Notes added to a slide that had none.” View > Notes Page shows \
        the slide image and the note.",
        "created.pptx",
        &[&section_receipt, &receipt],
    ));
    let bare = without_notes(&report);
    files.push(file(
        "source-report-no-notes.pptx",
        &bare,
        "`source-report.pptx` without any notes pages, notes master or the \
        master's theme: two slides, no speaker notes. The source for the next \
        file.",
    ));
    let bare = SlidesDocument::open(bare).unwrap();
    let (master_added, receipt) = bare
        .apply(&transaction(
            &bare,
            vec![
                SlidesOperation::SetNotes {
                    part: "ppt/slides/slide1.xml".into(),
                    text: "Draft notes under the template notes master.".into(),
                },
                SlidesOperation::SetNotes {
                    part: "ppt/slides/slide2.xml".into(),
                    text: "Second slide notes.".into(),
                },
                SlidesOperation::ReplaceNotesText {
                    part: "ppt/slides/slide1.xml".into(),
                    find: "Draft".into(),
                    replace: "Final".into(),
                    occurrence: None,
                },
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-notes-master-added.pptx",
        master_added.source_bytes(),
        "`source-report-no-notes.pptx` given GlassSlides' default notes master: \
        slide 1's note reads “Final notes under the template notes master.” \
        and slide 2's “Second slide notes.” View > Notes Master opens without \
        a repair prompt; its slide image box is 16:9.",
        "source-report-no-notes.pptx",
        &[&receipt],
    ));

    // Shape authoring: on report.pptx's slide 1, a 14 pt text box and one
    // shape of each outline (the rounded rectangle without a fill, so it
    // takes the theme's accent 1); on the created deck, a text box and a
    // rectangle. Every box is unrotated so the geometry probe reports it.
    let box_at = |x: f64, y: f64, width: f64, height: f64| SlideRect {
        x,
        y,
        width,
        height,
        rotation: 0.0,
    };
    let shape = |part: &str, rect: SlideRect, geometry, fill: Option<&str>, text: &str| {
        SlidesOperation::InsertShape {
            part: part.into(),
            rect,
            geometry,
            fill: fill.map(str::to_owned),
            text: Some(text.into()),
        }
    };
    let document = SlidesDocument::open(report.clone()).unwrap();
    let (authored, receipt) = document
        .apply(&transaction(
            &document,
            vec![
                SlidesOperation::InsertTextBox {
                    part: slide_1.into(),
                    rect: box_at(80.0, 300.0, 250.0, 40.0),
                    text: "Source: company filings".into(),
                    font_size: Some(14.0),
                },
                shape(
                    slide_1,
                    box_at(400.0, 290.0, 90.0, 60.0),
                    SlidesPresetGeometry::Rect,
                    Some("#1F4E79"),
                    "Rect",
                ),
                shape(
                    slide_1,
                    box_at(500.0, 290.0, 90.0, 60.0),
                    SlidesPresetGeometry::RoundRect,
                    None,
                    "Round",
                ),
                shape(
                    slide_1,
                    box_at(600.0, 290.0, 90.0, 60.0),
                    SlidesPresetGeometry::Ellipse,
                    Some("#00B050"),
                    "Oval",
                ),
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 4);
    files.push(edited(
        "edited-insert-objects.pptx",
        authored.source_bytes(),
        "Slide 1 gains, on top: a text box at 80, 300 pt reading “Source: \
        company filings” in 14 pt with no fill or outline; a #1F4E79 rectangle \
        “Rect”, a rounded rectangle “Round” in the theme's accent 1 (#4F81BD) \
        and a #00B050 oval “Oval”, each 90 × 60 pt at y 290 with centred text \
        and no outline. Everything else is unchanged. No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));
    let (authored, receipt) = created
        .apply(&transaction(
            &created,
            vec![
                SlidesOperation::InsertTextBox {
                    part: slide_1.into(),
                    rect: box_at(60.0, 340.0, 300.0, 40.0),
                    text: "Created-deck note".into(),
                    font_size: None,
                },
                shape(
                    slide_1,
                    box_at(480.0, 300.0, 180.0, 80.0),
                    SlidesPresetGeometry::Rect,
                    None,
                    "Theme accent",
                ),
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 2);
    files.push(edited(
        "created-insert-objects.pptx",
        authored.source_bytes(),
        "`created.pptx` with a text box “Created-deck note” at 60, 340 pt in \
        the deck's default size, and a rectangle “Theme accent” in the accent \
        1 colour at 480, 300 pt. No repair prompt.",
        "created.pptx",
        &[&receipt],
    ));

    // Pictures and stacking: on report.pptx's slide 1, a PNG (left half
    // #C00000, right half #00B050) at 400, 200 pt, 160 × 80, over the
    // rounded rectangle (shape 4), which set_z_order then brings back to
    // the front; on slide 2, a solid #7030A0 JPEG at its natural size. On
    // the created deck, which has no PNG content type, a PNG at its natural
    // size.
    let (red, green, purple) = ([0xC0, 0, 0], [0, 0xB0, 0x50], [0x70, 0x30, 0xA0]);
    let image = |bytes: Vec<u8>, alt_text: &str| SlidesImageSpec {
        bytes,
        alt_text: alt_text.into(),
    };
    let document = SlidesDocument::open(report.clone()).unwrap();
    let (pictured, receipt) = document
        .apply(&transaction(
            &document,
            vec![
                SlidesOperation::InsertImage {
                    part: slide_1.into(),
                    rect: Some(box_at(400.0, 200.0, 160.0, 80.0)),
                    image: image(
                        picture(160, 80, red, green, image::ImageFormat::Png),
                        "Red and green halves",
                    ),
                },
                SlidesOperation::SetZOrder {
                    anchor: SlidesAnchor {
                        part: slide_1.into(),
                        shape_id: "4".into(),
                    },
                    position: SlidesZOrder::Front,
                },
                SlidesOperation::InsertImage {
                    part: "ppt/slides/slide2.xml".into(),
                    rect: None,
                    image: image(
                        picture(160, 160, purple, purple, image::ImageFormat::Jpeg),
                        "Purple square",
                    ),
                },
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 2);
    files.push(edited(
        "edited-insert-image.pptx",
        pictured.source_bytes(),
        "Slide 1 gains a picture, red on its left half and green on its right, \
        at 400, 200 pt, 160 × 80; the blue rounded rectangle “Retained \
        geometry” is drawn in front of it. Its alt text (Format Picture > Alt \
        Text) reads “Red and green halves”. Slide 2 gains a purple 120 × 120 \
        pt square picture in the middle of the slide, alt text “Purple \
        square”. No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));
    let (pictured, receipt) = created
        .apply(&transaction(
            &created,
            vec![SlidesOperation::InsertImage {
                part: slide_1.into(),
                rect: None,
                image: image(
                    picture(240, 120, red, green, image::ImageFormat::Png),
                    "Natural-size halves",
                ),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 1);
    files.push(edited(
        "created-insert-image.pptx",
        pictured.source_bytes(),
        "`created.pptx` with a red-and-green picture, 180 × 90 pt, in the \
        middle of the slide, alt text “Natural-size halves”. No repair prompt.",
        "created.pptx",
        &[&receipt],
    ));

    // Text formatting: on report.pptx's slide 1, the body placeholder (two
    // bulleted paragraphs, sizes one explicit and one inherited) bold,
    // italic, #C00000 and centred; the title #1F4E79 and right-aligned; the
    // rounded rectangle (text white through its shape style) bold and
    // #FFFF00; on slide 2, the linked text box italic, #00B050 and centred,
    // keeping its hyperlink. On the created deck, the title bold, italic,
    // #7030A0 and left-aligned, and the body justified.
    let format = |anchor: &SlidesAnchor,
                  bold: Option<bool>,
                  italic: Option<bool>,
                  color: Option<&str>,
                  alignment: Option<SlidesTextAlignment>| {
        SlidesOperation::SetTextFormat {
            anchor: anchor.clone(),
            bold,
            italic,
            color: color.map(str::to_owned),
            alignment,
        }
    };
    let on = |part: &str, shape_id: &str| SlidesAnchor {
        part: part.into(),
        shape_id: shape_id.into(),
    };
    let document = SlidesDocument::open(report.clone()).unwrap();
    let (formatted, receipt) = document
        .apply(&transaction(
            &document,
            vec![
                format(
                    &on(slide_1, "3"),
                    Some(true),
                    Some(true),
                    Some("#C00000"),
                    Some(SlidesTextAlignment::Center),
                ),
                format(
                    &on(slide_1, "2"),
                    None,
                    None,
                    Some("#1F4E79"),
                    Some(SlidesTextAlignment::Right),
                ),
                format(&on(slide_1, "4"), Some(true), None, Some("#FFFF00"), None),
                format(
                    &on("ppt/slides/slide2.xml", "4"),
                    None,
                    Some(true),
                    Some("#00B050"),
                    Some(SlidesTextAlignment::Center),
                ),
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-text-format.pptx",
        formatted.source_bytes(),
        "Slide 1: both body bullets are bold, italic, dark red (#C00000) and \
        centred; the title is dark blue (#1F4E79) and right-aligned, not bold; \
        “Retained geometry” in the blue rounded rectangle is bold and yellow \
        (#FFFF00). Slide 2: “Source link” is italic, centred and green \
        (#00B050), not the theme’s hyperlink colour, and still opens \
        https://example.com/report. No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));
    let created_slide = &created.descriptor().slides[0];
    let (title, body) = (
        &created_slide.shapes[0].anchor,
        &created_slide.shapes[1].anchor,
    );
    let (formatted, receipt) = created
        .apply(&transaction(
            &created,
            vec![
                format(
                    title,
                    Some(true),
                    Some(true),
                    Some("#7030A0"),
                    Some(SlidesTextAlignment::Left),
                ),
                format(body, None, None, None, Some(SlidesTextAlignment::Justify)),
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "created-text-format.pptx",
        formatted.source_bytes(),
        "`created.pptx` with the title bold, italic, purple (#7030A0) and \
        left-aligned, and both body bullets justified (each one line, so they \
        sit at the left). No repair prompt.",
        "created.pptx",
        &[&receipt],
    ));

    // Slide 2's table: one cell's value, and a cell rewritten on two lines.
    let cell = |row, column, text: &str| SlidesOperation::SetTableCellText {
        anchor: on("ppt/slides/slide2.xml", "3"),
        row,
        column,
        text: text.into(),
    };
    let (tabled, receipt) = document
        .apply(&transaction(
            &document,
            vec![cell(1, 1, "125"), cell(0, 0, "Metric\nFY26")],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "edited-table-cells.pptx",
        tabled.source_bytes(),
        "Slide 2's table reads “Metric” over “FY26” (two paragraphs in one \
        cell) in its top-left cell and “125” where it read “120”; “Value” and \
        “Revenue” are unchanged, and the table keeps its style, two columns \
        and two rows (PowerPoint may grow the first row to fit its two lines). \
        No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));

    // Tables: on report slide 1, a three-by-three table with a header row;
    // on the created deck, a two-by-three table without one. Both name
    // PowerPoint's default style, which GlassSlides does not draw.
    let grid = |rows: &[&[&str]]| -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|text| (*text).to_owned()).collect())
            .collect()
    };
    let (tabled, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::InsertTable {
                part: slide_1.into(),
                rect: box_at(72.0, 200.0, 432.0, 90.0),
                rows: grid(&[
                    &["Metric", "Q3", "Q4"],
                    &["Revenue", "120", "125"],
                    &["Margin", "41%", "43%"],
                ]),
                header: true,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 1);
    files.push(edited(
        "edited-insert-table.pptx",
        tabled.source_bytes(),
        "Slide 1 gains, on top, a three-column table at 72, 200 pt, 432 × 90 \
        pt: “Metric, Q3, Q4” / “Revenue, 120, 125” / “Margin, 41%, 43%”, each \
        column 144 pt and each row 30 pt. Table Design shows Medium Style 2 - \
        Accent 1 with Header Row and Banded Rows ticked: a blue header row \
        with white text over light banded rows. Everything else is unchanged. \
        No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));
    let (tabled, receipt) = created
        .apply(&transaction(
            &created,
            vec![SlidesOperation::InsertTable {
                part: slide_1.into(),
                rect: box_at(72.0, 250.0, 576.0, 58.4),
                rows: grid(&[&["North", "12", "14"], &["South", "9", "11"]]),
                header: false,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 1);
    files.push(edited(
        "created-insert-table.pptx",
        tabled.source_bytes(),
        "`created.pptx` with a three-column, two-row table at 72, 250 pt, 576 × \
        58.4 pt: “North, 12, 14” / “South, 9, 11”. Table Design shows Medium \
        Style 2 - Accent 1 with Banded Rows ticked and Header Row not ticked: \
        no blue header row. No repair prompt.",
        "created.pptx",
        &[&receipt],
    ));

    // Charts drawn as shapes: on report slide 1, a two-series column chart;
    // on the created deck, a pie chart then redrawn from a new table.
    let series = |name: &str, values: &[f64]| SlidesChartSeries {
        name: name.into(),
        values: values.to_vec(),
    };
    let texts = |values: &[&str]| values.iter().map(|text| (*text).to_owned()).collect();
    let column = SlidesChartSpec {
        kind: SlidesChartKind::Column,
        title: Some("Revenue by region".into()),
        categories: texts(&["North", "South", "East", "West"]),
        series: vec![
            series("FY24", &[120.0, 95.5, 143.0, 88.0]),
            series("FY25", &[131.0, 102.0, 150.0, -12.0]),
        ],
        number_format: Some("$#,##0".into()),
    };
    let (charted, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::InsertChart {
                part: slide_1.into(),
                rect: box_at(60.0, 150.0, 420.0, 230.0),
                chart: column,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed && receipt.created_shapes.len() == 1);
    files.push(edited(
        "edited-insert-chart.pptx",
        charted.source_bytes(),
        "Slide 1 gains, on top, a group “Chart 6” at 60, 150 pt, 420 × 230 pt: \
        a column chart titled “Revenue by region”, blue FY24 and red FY25 bars \
        for North, South, East and West (West's FY25 bar below the zero line), \
        gridlines, value labels from -$50 to $150 and a legend. It is shapes, \
        not a chart: selecting it selects a group, and Chart Design and Edit \
        Data do not appear. Record whether PowerPoint keeps the group's tag \
        (File > Save As, then reopen in GlassSlides: the object still reads as \
        a chart). No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));
    let pie = |values: &[f64]| SlidesChartSpec {
        kind: SlidesChartKind::Pie,
        title: Some("Share".into()),
        categories: texts(&["North", "South", "East"]),
        series: vec![series("Share", values)],
        number_format: None,
    };
    let (charted, pie_receipt) = created
        .apply(&transaction(
            &created,
            vec![SlidesOperation::InsertChart {
                part: slide_1.into(),
                rect: box_at(160.0, 150.0, 400.0, 240.0),
                chart: pie(&[50.0, 30.0, 20.0]),
            }],
        ))
        .unwrap();
    assert!(pie_receipt.verification.passed && pie_receipt.created_shapes.len() == 1);
    let anchor = pie_receipt.created_shapes[0].clone();
    let (charted, receipt) = charted
        .apply(&transaction(
            &charted,
            vec![SlidesOperation::UpdateChartData {
                anchor,
                chart: pie(&[20.0, 30.0, 50.0]),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    files.push(edited(
        "created-update-chart.pptx",
        charted.source_bytes(),
        "`created.pptx` with a pie chart “Share” at 160, 150 pt, 400 × 240 pt, \
        redrawn by `update_chart_data`: North 20%, South 30%, East 50%, \
        clockwise from twelve o'clock, with a legend. No repair prompt.",
        "created.pptx",
        &[&pie_receipt, &receipt],
    ));

    // Deck assertions: report.pptx keeping three in a new presentation tags
    // part, which no slide names.
    let document = SlidesDocument::open(report.clone()).unwrap();
    let assertion = |id: &str, scope, predicate| SlidesOperation::AddAssertion {
        assertion: SlidesAssertion {
            id: id.into(),
            scope,
            predicate,
        },
    };
    let (asserted, receipt) = document
        .apply(&transaction(
            &document,
            vec![
                assertion(
                    "fits",
                    SlidesAssertionScope::Deck {},
                    SlidesAssertionPredicate::TextFits {},
                ),
                assertion(
                    "margin",
                    SlidesAssertionScope::Slides {
                        parts: vec![slide_1.into()],
                    },
                    SlidesAssertionPredicate::WithinSafeMargin { inset_pt: 18.0 },
                ),
                assertion(
                    "titled",
                    SlidesAssertionScope::Deck {},
                    SlidesAssertionPredicate::HasTitle {},
                ),
            ],
        ))
        .unwrap();
    assert!(receipt.verification.passed && asserted.descriptor().assertions.len() == 3);
    files.push(edited(
        "edited-assertions.pptx",
        asserted.source_bytes(),
        "`report.pptx` unchanged on every slide: its three deck assertions \
        (text fits, an 18 pt safe margin on slide 1, titles present) live in a \
        new presentation tags part `ppt/tags/tag1.xml` that no slide names, so \
        nothing shows in PowerPoint. Record whether PowerPoint keeps the tag \
        on save (File > Save As, then reopen in GlassSlides: Review > Checks \
        still lists the three). LibreOffice drops it. No repair prompt.",
        "source-report.pptx",
        &[&receipt],
    ));

    // A macro-enabled deck: the breadth corpus's synthetic wiring (an inert
    // project part, not VBA), and its title edited. GlassSlides keeps the
    // package macro-enabled and the project part byte for byte.
    let macro_wired = std::fs::read(fixtures.join("macro-wired.pptm")).unwrap();
    files.push(file(
        "source-macro-wired.pptm",
        &macro_wired,
        "A macro-enabled presentation, one slide titled “Macro wiring”, from \
        the breadth corpus: its `ppt/vbaProject.bin` is inert text standing in \
        for a VBA project, not VBA. Record exactly what PowerPoint says about \
        the macros and the project (a damaged-project message names the \
        synthetic payload, not GlassSlides), and whether Save As > PowerPoint \
        Macro-Enabled Presentation keeps the project part.",
    ));
    let document = SlidesDocument::open(macro_wired).unwrap();
    assert!(document.descriptor().has_macros);
    let title = document.descriptor().slides[0].shapes[0].anchor.clone();
    let (macro_edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetText {
                anchor: title,
                text: "Macro wiring kept".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed && macro_edited.descriptor().has_macros);
    files.push(edited(
        "edited-macro-wired.pptm",
        macro_edited.source_bytes(),
        "`source-macro-wired.pptm` with its title reading “Macro wiring \
        kept”; the macro-enabled content type, the `vbaProject` relationship \
        and the project part are the source's, byte for byte. PowerPoint \
        should treat its macros exactly as it treats the source's, with no \
        repair prompt the source does not also give.",
        "source-macro-wired.pptm",
        &[&receipt],
    ));

    // Review comments, which GlassSlides reads and never writes: the breadth
    // corpus's legacy and modern comment decks, as GlassSlides reads them.
    let legacy = std::fs::read(fixtures.join("comments-legacy.pptx")).unwrap();
    assert_eq!(
        comment_threads(&legacy),
        ["Ada Reviewer: Check the quarter totals. None / Bo Editor: Totals checked against the model."]
    );
    files.push(file(
        "source-comments-legacy.pptx",
        &legacy,
        "One slide, “Legacy comments”, with one legacy comment: Ada Reviewer's \
        “Check the quarter totals.” and Bo Editor's reply “Totals checked \
        against the model.” The comments pane shows that thread, as \
        GlassSlides reads it. Record whether PowerPoint offers to convert it \
        to a modern comment. No repair prompt.",
    ));
    let modern = std::fs::read(fixtures.join("comments-modern.pptx")).unwrap();
    assert_eq!(
        comment_threads(&modern),
        [
            "Ada Reviewer: Check the quarter totals. Some(Active) / Bo Editor: Totals checked against the model.",
            "Bo Editor: Shorten the title. Some(Resolved)",
        ]
    );
    files.push(file(
        "source-comments-modern.pptx",
        &modern,
        "One slide, “Modern comments”, with two modern comments: Ada \
        Reviewer's “Check the quarter totals.” on the slide, with Bo Editor's \
        reply “Totals checked against the model.”, and Bo Editor's resolved \
        “Shorten the title.” on the title. The comments pane shows both, the \
        second resolved, as GlassSlides reads them; no other reader here \
        reads modern comments, so this is the first independent check. No \
        repair prompt.",
    ));

    files
}
