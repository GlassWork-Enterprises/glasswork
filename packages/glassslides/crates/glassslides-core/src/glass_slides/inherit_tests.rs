//! Placeholder inheritance (`inherit.rs`): typography, the font-size edit
//! that reads the XML, not the descriptor, to decide a no-op, and geometry.
use super::tests::assert_drawing_namespaces;
use super::*;
use crate::opc_package::{save_patched, PartPatches};
use SlideTextSizeSource::{Default as AppDefault, Layout, Master, Paragraph, Presentation, Run};

pub(super) const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
pub(super) const SLIDE: &str = "ppt/slides/slide1.xml";
pub(super) const SLIDE2: &str = "ppt/slides/slide2.xml";
const TITLE_ONLY_LAYOUT: &str = "ppt/slideLayouts/slideLayout6.xml";
const LAYOUT: &str = "ppt/slideLayouts/slideLayout2.xml";
pub(super) const MASTER: &str = "ppt/slideMasters/slideMaster1.xml";
const THEME: &str = "ppt/theme/theme1.xml";
const PRESENTATION: &str = "ppt/presentation.xml";

pub(super) type Rewrite<'a> = (&'a str, &'a dyn Fn(&str) -> String);

/// report.pptx with each named part rewritten; a rewrite must change it.
fn report_bytes(rewrites: &[Rewrite]) -> Vec<u8> {
    rewrite(REPORT, rewrites)
}

/// `deck` with each named part rewritten; a rewrite must change it.
fn rewrite(deck: &[u8], rewrites: &[Rewrite]) -> Vec<u8> {
    let package = Package::open(deck, LIMITS).unwrap();
    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    for (part, rewrite) in rewrites {
        let source = sources
            .remove(*part)
            .unwrap_or_else(|| package.xml(part).unwrap().to_owned());
        let rewritten = rewrite(&source);
        assert_ne!(rewritten, source, "the {part} rewrite matched nothing");
        sources.insert((*part).to_owned(), rewritten);
    }
    let patches: PartPatches = sources
        .into_iter()
        .map(|(part, source)| (part, Some(source.into_bytes())))
        .collect();
    save_patched(deck, &patches).unwrap()
}

pub(super) fn report(rewrites: &[Rewrite]) -> SlidesDocument {
    SlidesDocument::open(report_bytes(rewrites)).unwrap()
}

/// Replace the first `old` after `marker`.
pub(super) fn after(source: &str, marker: &str, old: &str, new: &str) -> String {
    let start = source.find(marker).expect("marker is present");
    let at = start + source[start..].find(old).expect("old follows marker");
    format!("{}{new}{}", &source[..at], &source[at + old.len()..])
}

pub(super) fn shape<'a>(document: &'a SlidesDocument, slide: usize, name: &str) -> &'a SlideShape {
    document.descriptor.slides[slide]
        .shapes
        .iter()
        .find(|shape| shape.name == name)
        .unwrap()
}

/// Size and source of the first run of a paragraph.
fn sized(shape: &SlideShape, paragraph: usize) -> (f64, SlideTextSizeSource) {
    let run = &shape.paragraphs[paragraph].runs[0];
    (run.size, run.size_source)
}

fn transaction(document: &SlidesDocument, edits: Vec<SlidesOperation>) -> SlidesTransaction {
    SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Inheritance test".into()),
        edits,
    }
}

fn set_font_size(
    document: &SlidesDocument,
    anchor: &SlidesAnchor,
    font_size: f64,
) -> SlidesTransaction {
    transaction(
        document,
        vec![SlidesOperation::SetFontSize {
            anchor: anchor.clone(),
            font_size,
        }],
    )
}

fn slide_xml(document: &SlidesDocument) -> String {
    part_xml(document, SLIDE)
}

pub(super) fn part_xml(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

#[test]
fn report_typography_resolves_through_the_master_and_theme() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    // No `sz` below the master: titleStyle gives 44 pt in the theme's major
    // face, centred; bodyStyle level 1 gives 32 pt.
    let title = shape(&document, 0, "Title 1");
    assert_eq!(sized(title, 0), (44.0, Master));
    assert_eq!(title.paragraphs[0].runs[0].source_family, "Calibri");
    assert_eq!(title.paragraphs[0].alignment, "ctr");
    let body = shape(&document, 0, "Content Placeholder 2");
    assert_eq!(sized(body, 0), (24.0, Run));
    assert_eq!(sized(body, 1), (32.0, Master));
    assert_eq!(body.paragraphs[1].runs[0].source_family, "Calibri");
    assert_eq!(body.paragraphs[1].alignment, "l");
    // Objects that are not placeholders take the master's otherStyle.
    assert_eq!(
        sized(shape(&document, 0, "Rounded Rectangle 3"), 0),
        (18.0, Master)
    );
    assert_eq!(sized(shape(&document, 1, "Title 1"), 0), (44.0, Master));
    assert_eq!(sized(shape(&document, 1, "TextBox 3"), 0), (18.0, Master));
    // Created decks inherit the template master's title and body sizes.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["Point".into()],
        notes: vec![],
    }])
    .unwrap();
    let slide = &created.descriptor.slides[0];
    let placeholder = |kind: &str| {
        slide
            .shapes
            .iter()
            .find(|shape| {
                shape
                    .placeholder
                    .as_deref()
                    .is_some_and(|ph| ph.starts_with(kind))
            })
            .unwrap()
    };
    assert_eq!(sized(placeholder("title:"), 0), (44.0, Master));
    assert_eq!(sized(placeholder("obj:"), 0), (32.0, Master));
}

#[test]
fn a_created_title_fits_its_box_at_the_inherited_size() {
    // generate.py's 0.7 in title box cannot hold the 44 pt the master sets,
    // so every created deck would report an overflow on slide 1;
    // normalize_template.py gives the template title the master's box.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["Point".into()],
        notes: vec![],
    }])
    .unwrap();
    let title = shape(&created, 0, "Title 1");
    let rect = title.rect.unwrap();
    let fit = created
        .render(0)
        .unwrap()
        .text_fit
        .into_iter()
        .find(|fit| fit.shape_id == title.anchor.shape_id)
        .unwrap();
    println!(
        "created title: box {}x{} pt at y {} pt; {:?} pt; measured {}x{} pt; {:?}",
        rect.width,
        rect.height,
        rect.y,
        sized(title, 0),
        fit.measured_width,
        fit.measured_height,
        fit.status
    );
    assert_eq!(sized(title, 0), (44.0, Master));
    assert_eq!(
        fit.status,
        SlideTextFitStatus::FitsPreview,
        "{fit:?} in {rect:?}"
    );
}

#[test]
fn each_inheritance_level_overrides_the_ones_below_it() {
    // Body paragraph 2 of slide 1, "Cash generation improved", at level 1.
    let paragraph_size =
        |rewrites: &[Rewrite]| sized(shape(&report(rewrites), 0, "Content Placeholder 2"), 1);
    let own_list = |source: &str| {
        source.replace(
            r#"<a:lstStyle/><a:p><a:r><a:rPr sz="2400"/>"#,
            r#"<a:lstStyle><a:lvl1pPr><a:defRPr sz="1300"/></a:lvl1pPr></a:lstStyle><a:p><a:r><a:rPr sz="2400"/>"#,
        )
    };
    let paragraph = |source: &str| {
        source.replace(
            "<a:p><a:r><a:t>Cash",
            r#"<a:p><a:pPr><a:defRPr sz="1400"/></a:pPr><a:r><a:t>Cash"#,
        )
    };
    let layout = |source: &str| {
        after(
            source,
            r#"<p:ph idx="1"/>"#,
            "<a:lstStyle/>",
            r#"<a:lstStyle><a:lvl1pPr><a:defRPr sz="1200"/></a:lvl1pPr></a:lstStyle>"#,
        )
    };
    let master_placeholder = |source: &str| {
        after(
            source,
            r#"<p:ph type="body" idx="1"/>"#,
            "<a:lstStyle/>",
            r#"<a:lstStyle><a:lvl1pPr><a:defRPr sz="1100"/></a:lvl1pPr></a:lstStyle>"#,
        )
    };
    let no_body_style = |source: &str| source.replace(r#"sz="3200" "#, "");
    let no_presentation_default = |source: &str| source.replacen(r#"sz="1800" "#, "", 1);

    assert_eq!(paragraph_size(&[]), (32.0, Master));
    assert_eq!(
        paragraph_size(&[(MASTER, &no_body_style)]),
        (18.0, Presentation)
    );
    assert_eq!(
        paragraph_size(&[
            (MASTER, &no_body_style),
            (PRESENTATION, &no_presentation_default)
        ]),
        (18.0, AppDefault)
    );
    assert_eq!(
        paragraph_size(&[(MASTER, &master_placeholder)]),
        (11.0, Master)
    );
    assert_eq!(
        paragraph_size(&[(MASTER, &master_placeholder), (LAYOUT, &layout)]),
        (12.0, Layout)
    );
    assert_eq!(
        paragraph_size(&[(LAYOUT, &layout), (SLIDE, &own_list)]),
        (13.0, SlideTextSizeSource::Shape)
    );
    assert_eq!(
        paragraph_size(&[(SLIDE, &own_list), (SLIDE, &paragraph)]),
        (14.0, Paragraph)
    );
    // The paragraph level picks the matching level of every list style.
    let second_level = |source: &str| {
        source.replace(
            "<a:p><a:r><a:t>Cash",
            r#"<a:p><a:pPr lvl="1"/><a:r><a:t>Cash"#,
        )
    };
    assert_eq!(paragraph_size(&[(SLIDE, &second_level)]), (28.0, Master));
}

#[test]
fn theme_faces_weight_and_style_inherit_and_the_run_overrides_them() {
    let title_run =
        |rewrites: &[Rewrite]| shape(&report(rewrites), 0, "Title 1").paragraphs[0].runs[0].clone();
    // +mj-lt names the theme's major face; body text keeps the minor face.
    let major = |source: &str| {
        source.replacen(
            r#"<a:majorFont><a:latin typeface="Calibri"/>"#,
            r#"<a:majorFont><a:latin typeface="Cambria"/>"#,
            1,
        )
    };
    let document = report(&[(THEME, &major)]);
    assert_eq!(
        shape(&document, 0, "Title 1").paragraphs[0].runs[0].source_family,
        "Cambria"
    );
    assert_eq!(
        shape(&document, 0, "Content Placeholder 2").paragraphs[1].runs[0].source_family,
        "Calibri"
    );
    let unnamed = |source: &str| {
        source.replacen(
            r#"<a:majorFont><a:latin typeface="Calibri"/>"#,
            r#"<a:majorFont><a:latin typeface=""/>"#,
            1,
        )
    };
    assert_eq!(
        title_run(&[(THEME, &unnamed)]).source_family,
        "theme major font"
    );
    // Weight and style inherit from titleStyle; the run's own values win.
    let bold_italic_master = |source: &str| {
        source.replace(
            r#"<a:defRPr sz="4400" "#,
            r#"<a:defRPr sz="4400" b="1" i="true" "#,
        )
    };
    // Calibri previews in Carlito, whose bold is 700.
    let inherited = title_run(&[(MASTER, &bold_italic_master)]);
    assert_eq!((inherited.weight, inherited.italic), (700, true));
    assert_eq!(inherited.family, "Carlito");
    let own_run = |source: &str| {
        source.replace(
            "<a:r><a:t>Quarterly",
            r#"<a:r><a:rPr b="0" i="0"><a:latin typeface="Georgia"/></a:rPr><a:t>Quarterly"#,
        )
    };
    let own = title_run(&[(MASTER, &bold_italic_master), (SLIDE, &own_run)]);
    assert_eq!((own.weight, own.italic), (400, false));
    assert_eq!(own.source_family, "Georgia");
    assert_eq!((own.size, own.size_source), (44.0, Master));
}

#[test]
fn a_placeholder_without_idx_inherits_from_the_layout_placeholder_of_its_type() {
    // Slide 2's title has no idx and an empty spPr. A typeless, idx-less body
    // placeholder listed first in its layout has the schema idx 0 as well;
    // matching on idx alone would give the title that body's size and box.
    let decoy = |source: &str| {
        after(
            source,
            "</p:grpSpPr>",
            "<p:sp>",
            r#"<p:sp><p:nvSpPr><p:cNvPr id="9" name="Decoy"/><p:cNvSpPr/><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="127000" cy="127000"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:lstStyle><a:lvl1pPr><a:defRPr sz="1000"/></a:lvl1pPr></a:lstStyle><a:p/></p:txBody></p:sp><p:sp>"#,
        )
    };
    let document = report(&[(TITLE_ONLY_LAYOUT, &decoy)]);
    let title = shape(&document, 1, "Title 1");
    assert_eq!(sized(title, 0), (44.0, Master));
    // The layout's title has no transform, so the master's title box
    // applies, not the decoy's 10 pt square.
    assert_eq!(title.rect, Some(master_title_box()));
    assert_eq!(title.geometry_source, Some(SlideGeometrySource::Master));
}

#[test]
fn a_placeholder_matched_by_idx_takes_the_type_its_layout_declares() {
    // A typeless slide placeholder reads as `obj`, a body kind. Matched by
    // idx to the layout's date placeholder, it inherits the master's date
    // style (12 pt), not the body style (32 pt).
    let date = |source: &str| {
        source.replace(
            "</p:spTree>",
            r#"<p:sp><p:nvSpPr><p:cNvPr id="6" name="Date"/><p:cNvSpPr/><p:nvPr><p:ph idx="10"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>1/27/13</a:t></a:r></a:p></p:txBody></p:sp></p:spTree>"#,
        )
    };
    let document = report(&[(SLIDE, &date)]);
    assert_eq!(sized(shape(&document, 0, "Date"), 0), (12.0, Master));
    // Without a size on the master's date placeholder, the master's text
    // styles decide: dates, footers and slide numbers take otherStyle (18 pt
    // here), as Apache POI does, not bodyStyle (32 pt, with bullets).
    let unsized_date = |source: &str| {
        after(
            source,
            r#"<p:ph type="dt" sz="half" idx="2"/>"#,
            r#"<a:defRPr sz="1200">"#,
            "<a:defRPr>",
        )
    };
    let document = report(&[(SLIDE, &date), (MASTER, &unsized_date)]);
    assert_eq!(sized(shape(&document, 0, "Date"), 0), (18.0, Master));
}

#[test]
fn a_placeholder_whose_idx_matches_nothing_falls_back_to_its_type() {
    // The layout's title has no idx (schema 0); a slide title with idx 99
    // still inherits from it because it declares type="title".
    let numbered = |source: &str| {
        source.replacen(
            r#"<p:ph type="title"/>"#,
            r#"<p:ph type="title" idx="99"/>"#,
            1,
        )
    };
    let layout_title = |source: &str| {
        after(
            source,
            r#"<p:ph type="title"/>"#,
            "<a:lstStyle/>",
            r#"<a:lstStyle><a:lvl1pPr><a:defRPr sz="4000"/></a:lvl1pPr></a:lstStyle>"#,
        )
    };
    let document = report(&[(SLIDE, &numbered), (LAYOUT, &layout_title)]);
    assert_eq!(sized(shape(&document, 0, "Title 1"), 0), (40.0, Layout));
}

#[test]
fn a_size_outside_the_editable_range_reports_the_level_that_sets_it() {
    // OOXML allows up to 4000 pt; edits stop at 400. A read reports what the
    // deck says instead of skipping to a level below and misnaming the source.
    let run_size = |size: &'static str| {
        move |source: &str| {
            source.replace(
                "<a:r><a:t>Quarterly",
                &format!(r#"<a:r><a:rPr sz="{size}"/><a:t>Quarterly"#),
            )
        }
    };
    let large = run_size("48000");
    let document = report(&[(SLIDE, &large)]);
    assert_eq!(sized(shape(&document, 0, "Title 1"), 0), (480.0, Run));
    document.render(0).unwrap();
    // A size that is not a positive number is malformed and reads as unset.
    let zero = run_size("0");
    assert_eq!(
        sized(shape(&report(&[(SLIDE, &zero)]), 0, "Title 1"), 0),
        (44.0, Master)
    );
}

#[test]
fn an_unreadable_master_or_theme_drops_its_level_with_a_warning() {
    // Masters and themes only supply typography; the deck still opens.
    let missing_master = |source: &str| source.replace("slideMaster1.xml", "slideMaster9.xml");
    let document = report(&[(
        "ppt/slideLayouts/_rels/slideLayout2.xml.rels",
        &missing_master,
    )]);
    let title = shape(&document, 0, "Title 1");
    // titleStyle, which names +mj-lt, is gone with the master.
    assert_eq!(sized(title, 0), (18.0, Presentation));
    assert_eq!(
        title.paragraphs[0].runs[0].source_family,
        "theme minor font"
    );
    // Slide 2's layout still reaches the master.
    assert_eq!(sized(shape(&document, 1, "Title 1"), 0), (44.0, Master));
    let warned = |document: &SlidesDocument, part: &str| {
        document
            .descriptor
            .warnings
            .iter()
            .filter(|warning| warning.contains(part))
            .count()
    };
    assert_eq!(warned(&document, "slideMaster9.xml"), 1);
    // A layout with no master relationship at all degrades the same way.
    let no_master = |source: &str| {
        let start = source.find("<Relationship ").unwrap();
        let end = source.find("</Relationships>").unwrap();
        format!("{}{}", &source[..start], &source[end..])
    };
    let document = report(&[("ppt/slideLayouts/_rels/slideLayout2.xml.rels", &no_master)]);
    assert_eq!(
        sized(shape(&document, 0, "Title 1"), 0),
        (18.0, Presentation)
    );
    assert_eq!(warned(&document, "no slideMaster relationship"), 1);
    let missing_theme = |source: &str| source.replace("theme1.xml", "theme9.xml");
    let document = report(&[(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        &missing_theme,
    )]);
    let title = shape(&document, 0, "Title 1");
    assert_eq!(sized(title, 0), (44.0, Master));
    assert_eq!(
        title.paragraphs[0].runs[0].source_family,
        "theme major font"
    );
    // Two layouts share the master: one warning.
    assert_eq!(warned(&document, "theme"), 1);
}

#[test]
fn font_size_equal_to_an_inherited_size_is_written_and_replays() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let title = shape(&document, 0, "Title 1").anchor.clone();
    let edit = set_font_size(&document, &title, 44.0);
    let (written, receipt) = document.apply(&edit).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(slide_xml(&written).contains(r#"<a:r><a:rPr sz="4400"/><a:t>Quarterly"#));
    assert_eq!(sized(written.shape(&title).unwrap(), 0), (44.0, Run));
    let replayed =
        verify_slides_transaction(REPORT.to_vec(), &edit, written.source_bytes()).unwrap();
    assert!(replayed.verification.passed);
    // Every run now carries 44 pt: the same request is a no-op.
    let (unchanged, receipt) = written
        .apply(&set_font_size(&written, &title, 44.0))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), written.source_bytes());
    // 18 pt on text that inherits 18 pt from the master pins it too.
    let rectangle = shape(&document, 0, "Rounded Rectangle 3");
    assert_eq!(sized(rectangle, 0), (18.0, Master));
    let (pinned, receipt) = document
        .apply(&set_font_size(&document, &rectangle.anchor, 18.0))
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(slide_xml(&pinned).contains(r#"<a:rPr sz="1800"/><a:t>Retained geometry"#));
}

#[test]
fn font_size_already_on_every_run_never_ships_a_reordered_tag() {
    // PowerPoint writes `sz` after `lang`; the attribute rewriter sorts
    // attributes, so rewriting an element that already carries the size
    // would change bytes without changing anything.
    // Each element that can carry the size (run, paragraph default, end mark)
    // already does, with `sz` first so a sorted rewrite would change bytes.
    let carried = |source: &str| {
        source.replace(
            "<a:p><a:r><a:t>Quarterly results — actual source</a:t></a:r></a:p>",
            r#"<a:p><a:pPr><a:defRPr sz="4400" lang="en-US"/></a:pPr><a:r><a:rPr sz="4400" lang="en-US"/><a:t>Quarterly results — actual source</a:t></a:r><a:endParaRPr sz="4400" lang="en-US"/></a:p>"#,
        )
    };
    let document = report(&[(SLIDE, &carried)]);
    let title = shape(&document, 0, "Title 1").anchor.clone();
    let (unchanged, receipt) = document
        .apply(&set_font_size(&document, &title, 44.0))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), document.source_bytes());
    let explicit = |source: &str| {
        source.replace(
            "<a:r><a:t>Quarterly results — actual source</a:t></a:r>",
            r#"<a:r><a:rPr sz="4400" lang="en-US"/><a:t>Quarterly results — actual source</a:t></a:r>"#,
        )
    };
    // An end-of-paragraph mark without the size is written; the run that
    // already carries it keeps its exact bytes.
    let end_mark = |source: &str| {
        source.replace(
            "actual source</a:t></a:r></a:p>",
            r#"actual source</a:t></a:r><a:endParaRPr lang="en-US"/></a:p>"#,
        )
    };
    let document = report(&[(SLIDE, &explicit), (SLIDE, &end_mark)]);
    let (written, receipt) = document
        .apply(&set_font_size(&document, &title, 44.0))
        .unwrap();
    assert!(receipt.verification.passed);
    let xml = slide_xml(&written);
    assert!(xml.contains(r#"<a:rPr sz="4400" lang="en-US"/>"#));
    assert!(xml.contains(r#"<a:endParaRPr lang="en-US" sz="4400"/>"#));
}

#[test]
fn font_size_within_float_error_of_two_decimals_is_written_and_verified_rounded() {
    let requested = 11.0 * 1.1;
    assert_ne!(requested, 12.1, "the probe must carry float error");
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let title = shape(&document, 0, "Title 1").anchor.clone();
    let edit = set_font_size(&document, &title, requested);
    let (written, receipt) = document.apply(&edit).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(slide_xml(&written).contains(r#"<a:rPr sz="1210"/>"#));
    assert_eq!(sized(written.shape(&title).unwrap(), 0), (12.1, Run));
    verify_slides_transaction(REPORT.to_vec(), &edit, written.source_bytes()).unwrap();
    let (_, receipt) = written
        .apply(&set_font_size(&written, &title, requested))
        .unwrap();
    assert!(
        !receipt.verification.passed,
        "the rounded size is already on every run"
    );
}

/// A box in points from EMU, converted as the reader converts it.
pub(super) fn emu_box(x: i64, y: i64, cx: i64, cy: i64) -> SlideRect {
    let points = |emu: i64| emu as f64 / 12700.0;
    SlideRect {
        x: points(x),
        y: points(y),
        width: points(cx),
        height: points(cy),
        rotation: 0.0,
    }
}

/// report.pptx's master title placeholder box.
pub(super) fn master_title_box() -> SlideRect {
    emu_box(457200, 274638, 8229600, 1143000)
}

/// Opt-in copies for the independent LibreOffice checks (see
/// `fixtures/slides/libreoffice_geometry_probe.py` and
/// `libreoffice_text_probe.py`), written only when
/// `GLASSSLIDES_PREVIEW_OUTPUT` names a directory, as in `tests.rs`: the
/// deck, and beside it the preview SVG of its first slide, whose lines and
/// marks the text probe's output is compared with.
pub(super) fn export(name: &str, document: &SlidesDocument) {
    if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
        let path = std::path::Path::new(&directory).join(name);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(&path, document.source_bytes()).unwrap();
        std::fs::write(path.with_extension("svg"), document.render(0).unwrap().svg).unwrap();
    }
}

pub(super) fn set_geometry(
    document: &SlidesDocument,
    anchor: &SlidesAnchor,
    rect: SlideRect,
) -> SlidesTransaction {
    transaction(
        document,
        vec![SlidesOperation::SetGeometry {
            anchor: anchor.clone(),
            rect,
        }],
    )
}

#[test]
fn a_placeholder_without_a_transform_takes_its_layout_or_master_box() {
    use SlideGeometrySource::{Explicit, Layout as FromLayout, Master as FromMaster};
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    // Slide 2's title has an empty spPr and slideLayout6's title has no
    // transform, so the master title's box applies.
    let title = shape(&document, 1, "Title 1");
    let rect = title.rect.unwrap();
    assert_eq!(rect, master_title_box());
    assert_eq!(title.geometry_source, Some(FromMaster));
    assert!(title.warnings.is_empty(), "{:?}", title.warnings);
    // It is drawn and measured like any other text object.
    let render = document.render(1).unwrap();
    assert!(render
        .svg
        .contains(&format!("translate({} {})", rect.x, rect.y)));
    assert!(render.svg.contains(">Table and link</tspan>"));
    assert!(render
        .text_fit
        .iter()
        .any(|fit| fit.shape_id == title.anchor.shape_id));
    // Every object with a transform of its own reports it.
    for other in document
        .descriptor
        .slides
        .iter()
        .flat_map(|slide| &slide.shapes)
    {
        if other.anchor != title.anchor {
            assert_eq!(other.geometry_source, Some(Explicit), "{}", other.name);
        }
    }
    // A layout placeholder's own transform wins over the master's.
    let layout_box = |source: &str| {
        after(
            source,
            r#"<p:ph type="title"/>"#,
            "<p:spPr/>",
            r#"<p:spPr><a:xfrm><a:off x="914400" y="914400"/><a:ext cx="7315200" cy="914400"/></a:xfrm></p:spPr>"#,
        )
    };
    let document = report(&[(TITLE_ONLY_LAYOUT, &layout_box)]);
    let title = shape(&document, 1, "Title 1");
    assert_eq!(title.rect, Some(emu_box(914400, 914400, 7315200, 914400)));
    assert_eq!(title.geometry_source, Some(FromLayout));
    export("report-layout-title-box.pptx", &document);
    // A typeless placeholder matched by idx to the layout's date takes the
    // master's date box. report.pptx keeps its imported 4:3 master, so that
    // box lies below the 16:9 slide, as it would in PowerPoint.
    let date = |source: &str| {
        source.replace(
            "</p:spTree>",
            r#"<p:sp><p:nvSpPr><p:cNvPr id="6" name="Date"/><p:cNvSpPr/><p:nvPr><p:ph idx="10"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>1/27/13</a:t></a:r></a:p></p:txBody></p:sp></p:spTree>"#,
        )
    };
    let document = report(&[(SLIDE, &date)]);
    let date = shape(&document, 0, "Date");
    assert_eq!(date.rect, Some(emu_box(457200, 6356350, 2133600, 365125)));
    assert_eq!(date.geometry_source, Some(FromMaster));
    export("report-date-by-idx.pptx", &document);
    // Objects that are not placeholders inherit no box.
    let unplaced = |source: &str| {
        source.replace(
            r#"<a:xfrm><a:off x="457200" y="2743200"/><a:ext cx="3657600" cy="457200"/></a:xfrm>"#,
            "",
        )
    };
    let document = report(&[(SLIDE2, &unplaced)]);
    let text_box = shape(&document, 1, "TextBox 3");
    assert_eq!((text_box.rect, text_box.geometry_source), (None, None));
    assert!(text_box
        .warnings
        .iter()
        .any(|warning| warning.contains("no resolved geometry")));
}

#[test]
fn created_placeholders_without_transforms_take_template_boxes_inside_the_slide() {
    use SlideGeometrySource::{Layout as FromLayout, Master as FromMaster};
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Inherited".into(),
        bullets: vec!["Point".into()],
        notes: vec![],
    }])
    .unwrap();
    let transforms = strip_transforms;
    let document =
        SlidesDocument::open(rewrite(created.source_bytes(), &[(SLIDE, &transforms)])).unwrap();
    let inside = |document: &SlidesDocument, rect: SlideRect| {
        rect.x >= 0.0
            && rect.y >= 0.0
            && rect.x + rect.width <= document.descriptor.width
            && rect.y + rect.height <= document.descriptor.height
    };
    let title = shape(&document, 0, "Title 1");
    let body = shape(&document, 0, "Content Placeholder 2");
    assert_eq!(title.rect, Some(emu_box(457200, 205979, 8229600, 857250)));
    assert_eq!(body.rect, Some(emu_box(457200, 1200150, 8229600, 3394472)));
    for placeholder in [title, body] {
        assert_eq!(placeholder.geometry_source, Some(FromMaster));
        assert!(
            inside(&document, placeholder.rect.unwrap()),
            "{placeholder:?}"
        );
    }
    // Binding the slide to Two Content gives the body that layout's left box.
    let (two_content, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetLayout {
                part: SLIDE.into(),
                layout_part: "ppt/slideLayouts/slideLayout4.xml".into(),
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    let body = shape(&two_content, 0, "Content Placeholder 2");
    assert_eq!(body.rect, Some(emu_box(457200, 1200150, 4038600, 3394472)));
    assert_eq!(body.geometry_source, Some(FromLayout));
    assert!(inside(&two_content, body.rect.unwrap()));
}

/// The created slide with its title's and body's transforms removed.
fn strip_transforms(source: &str) -> String {
    let mut output = source.to_owned();
    while let Some(start) = output.find("<a:xfrm>") {
        let end = output[start..].find("</a:xfrm>").unwrap() + start + "</a:xfrm>".len();
        output.replace_range(start..end, "");
    }
    output
}

#[test]
fn set_geometry_on_an_inherited_box_writes_the_placeholder_own_transform() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let title = shape(&document, 1, "Title 1").anchor.clone();
    // Setting the inherited box itself is a real edit: the title stops
    // following the master, as an inherited font size is still written.
    let edit = set_geometry(&document, &title, master_title_box());
    let (written, receipt) = document.apply(&edit).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(
        receipt.verification.checks.iter().any(|check| check
            .contains("inherited from its slide master placeholder and is now its own transform")),
        "{:?}",
        receipt.verification.checks
    );
    let geometry = |slides: &[Slide]| {
        slides[0]
            .shapes
            .iter()
            .find(|shape| shape.anchor == title)
            .unwrap()
            .geometry_source
    };
    assert_eq!(geometry(&receipt.before), Some(SlideGeometrySource::Master));
    assert_eq!(
        geometry(&receipt.after),
        Some(SlideGeometrySource::Explicit)
    );
    assert!(part_xml(&written, SLIDE2).contains(
        r#"<p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm></p:spPr>"#
    ));
    assert_eq!(
        written.shape(&title).unwrap().rect,
        Some(master_title_box())
    );
    verify_slides_transaction(REPORT.to_vec(), &edit, written.source_bytes()).unwrap();
    export("report-title-pinned.pptx", &written);
    // Now that the transform is the title's own, the same box is a no-op.
    let (unchanged, receipt) = written
        .apply(&set_geometry(&written, &title, master_title_box()))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), written.source_bytes());
    // A moved, rotated box; the rotation is written only when it is set.
    let moved = SlideRect {
        x: 54.0,
        rotation: 15.0,
        ..master_title_box()
    };
    let (written, receipt) = document
        .apply(&set_geometry(&document, &title, moved))
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(part_xml(&written, SLIDE2)
        .contains(r#"<p:spPr><a:xfrm rot="900000"><a:off x="685800" y="274638"/>"#));
    // Shape properties with attributes and children keep them; the
    // transform goes first, where the schema puts it.
    let filled = |source: &str| {
        source.replacen(
            "<p:spPr/>",
            r#"<p:spPr bwMode="auto"><a:noFill/></p:spPr>"#,
            1,
        )
    };
    let document = report(&[(SLIDE2, &filled)]);
    let (written, receipt) = document
        .apply(&set_geometry(&document, &title, moved))
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(part_xml(&written, SLIDE2).contains(
        r#"<p:spPr bwMode="auto"><a:xfrm rot="900000"><a:off x="685800" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm><a:noFill/></p:spPr>"#
    ));
}

#[test]
fn an_inherited_box_is_written_in_the_drawingml_namespace_in_scope() {
    const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    // Moved 18 pt right, so a reader that ignored the new transform and
    // kept inheriting would place the title elsewhere.
    let moved = SlideRect {
        x: 54.0,
        ..master_title_box()
    };
    let written = |name: &str, rewrite: &dyn Fn(&str) -> String| {
        let document = report(&[(SLIDE2, rewrite)]);
        let title = shape(&document, 1, "Title 1").anchor.clone();
        let (written, receipt) = document
            .apply(&set_geometry(&document, &title, moved))
            .unwrap();
        assert!(receipt.verification.passed);
        assert_eq!(
            written.shape(&title).unwrap().geometry_source,
            Some(SlideGeometrySource::Explicit)
        );
        let xml = part_xml(&written, SLIDE2);
        assert_drawing_namespaces(&xml, &["off", "ext"]);
        assert_eq!(written.shape(&title).unwrap().rect, Some(moved));
        export(name, &written);
        xml
    };
    // DrawingML as the default namespace: the transform is unprefixed.
    let default = |source: &str| {
        source
            .replace(
                &format!("xmlns:a=\"{DRAWING}\""),
                &format!("xmlns=\"{DRAWING}\""),
            )
            .replace("<a:", "<")
            .replace("</a:", "</")
    };
    assert!(written("report-title-moved-default-namespace.pptx", &default).contains(
        r#"<p:spPr><xfrm><off x="685800" y="274638"/><ext cx="8229600" cy="1143000"/></xfrm></p:spPr>"#
    ));
    // `a` bound to another namespace where the title's shape properties sit,
    // with DrawingML declared only on other elements: the transform
    // declares it.
    let local = |source: &str| {
        let bound = format!(" xmlns:a=\"{DRAWING}\"");
        source
            .replace(&bound, " xmlns:a=\"urn:x-decoy\"")
            .replace("<p:cNvSpPr>", &format!("<p:cNvSpPr{bound}>"))
            .replace("<p:txBody>", &format!("<p:txBody{bound}>"))
            .replace("<p:graphicFrame>", &format!("<p:graphicFrame{bound}>"))
            .replace("<p:spPr><a:xfrm>", &format!("<p:spPr{bound}><a:xfrm>"))
            .replace("<p:clrMapOvr>", &format!("<p:clrMapOvr{bound}>"))
    };
    assert!(
        written("report-title-moved-local-namespace.pptx", &local).contains(&format!(
            r#"<p:spPr><a:xfrm xmlns:a="{DRAWING}"><a:off x="685800" y="274638"/>"#
        ))
    );
}

#[test]
fn an_inherited_box_that_is_unreadable_is_never_rewritten() {
    let title_of = |document: &SlidesDocument| shape(document, 1, "Title 1").clone();
    // An inherited transform without an extent drops the box with a
    // warning; the deck still opens and nothing is written.
    let no_extent = |source: &str| {
        after(
            source,
            r#"<p:ph type="title"/>"#,
            r#"<a:ext cx="8229600" cy="1143000"/>"#,
            "",
        )
    };
    let document = report(&[(MASTER, &no_extent)]);
    let title = title_of(&document);
    assert_eq!((title.rect, title.geometry_source), (None, None));
    assert!(!title.geometry_editable);
    assert!(
        title.warnings.iter().any(|warning| warning
            .contains("The slide master placeholder's transform could not be read")),
        "{:?}",
        title.warnings
    );
    let error = document
        .apply(&set_geometry(&document, &title.anchor, master_title_box()))
        .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::RefusedEdit);
    assert!(
        error.message.contains("no transform of its own"),
        "{error:?}"
    );
}
