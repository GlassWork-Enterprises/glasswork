//! Backgrounds and layout and master artwork (`artwork.rs`), their colours
//! (`colour.rs`) and their preview (`render.rs`).
use super::inherit_tests::{export, Rewrite, MASTER, REPORT, SLIDE, SLIDE2};
use super::limits::MAX_GRADIENT_STOPS;
use super::*;
use crate::opc_package::{save_patched, PartPatches};

const MASTER_RELS: &str = "ppt/slideMasters/_rels/slideMaster1.xml.rels";
const LAYOUT: &str = "ppt/slideLayouts/slideLayout2.xml";
const LAYOUT_RELS: &str = "ppt/slideLayouts/_rels/slideLayout2.xml.rels";
const LOGO: &str = "ppt/media/logo.png";

/// report.pptx with each named part replaced by `edit` of its current text,
/// and each new part added. An edit must change its part.
fn deck(edits: &[Rewrite], added: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let mut patches = PartPatches::new();
    for (part, edit) in edits {
        let source = package.xml(part).unwrap();
        let edited = edit(source);
        assert_ne!(edited, source, "the {part} edit matched nothing");
        patches.insert((*part).to_owned(), Some(edited.into_bytes()));
    }
    for (part, bytes) in added {
        patches.insert((*part).to_owned(), Some(bytes.clone()));
    }
    save_patched(REPORT, &patches).unwrap()
}

fn open(edits: &[Rewrite], added: &[(&str, Vec<u8>)]) -> SlidesDocument {
    SlidesDocument::open(deck(edits, added)).unwrap()
}

/// A `width` by `height` PNG of one colour.
fn png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let image = image::DynamicImage::ImageRgb8(image::ImageBuffer::from_pixel(
        width,
        height,
        image::Rgb(rgb),
    ));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// A relationship `rId900` from a part's rels to `target`.
fn with_relationship(rels: &str, kind: &str, target: &str) -> String {
    rels.replace(
        "</Relationships>",
        &format!("<Relationship Id=\"rId900\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}\" Target=\"{target}\"/></Relationships>"),
    )
}

/// `objects` appended to a part's shape tree.
fn with_objects(source: &str, objects: &str) -> String {
    source.replacen("</p:spTree>", &format!("{objects}</p:spTree>"), 1)
}

/// `background` as the part's `p:bg`, replacing any it has.
fn with_background(source: &str, background: &str) -> String {
    let start = source.find("<p:cSld").unwrap();
    let open_end = start + source[start..].find('>').unwrap() + 1;
    let tree = source.find("<p:spTree>").unwrap();
    format!(
        "{}<p:bg>{background}</p:bg>{}",
        &source[..open_end],
        &source[tree..]
    )
}

fn picture(id: u32, name: &str, relationship: &str) -> String {
    format!(
        "<p:pic><p:nvPicPr><p:cNvPr id=\"{id}\" name=\"{name}\"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{relationship}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x=\"8001000\" y=\"4572000\"/><a:ext cx=\"762000\" cy=\"381000\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>"
    )
}

fn bar(id: u32, name: &str, fill: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"9144000\" cy=\"228600\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>{fill}</p:spPr></p:sp>"
    )
}

const GRADIENT: &str = "<p:bgPr><a:gradFill rotWithShape=\"1\"><a:gsLst><a:gs pos=\"100000\"><a:srgbClr val=\"FFFFFF\"/></a:gs><a:gs pos=\"0\"><a:schemeClr val=\"accent1\"><a:lumMod val=\"75000\"/></a:schemeClr></a:gs></a:gsLst><a:lin ang=\"5400000\" scaled=\"0\"/></a:gradFill><a:effectLst/></p:bgPr>";

/// A branded master: a logo picture, an accent bar, and a gradient.
fn branded() -> SlidesDocument {
    open(
        &[
            (MASTER, &|source| {
                with_background(
                    &with_objects(
                        source,
                        &format!(
                            "{}{}",
                            picture(90, "Logo", "rId900"),
                            bar(
                                91,
                                "Accent bar",
                                "<a:solidFill><a:schemeClr val=\"accent2\"/></a:solidFill>"
                            )
                        ),
                    ),
                    GRADIENT,
                )
            }),
            (MASTER_RELS, &|source| {
                with_relationship(source, "image", "../media/logo.png")
            }),
        ],
        &[(LOGO, png(40, 20, [200, 30, 40]))],
    )
}

#[test]
fn report_slides_inherit_the_master_background_reference_as_white() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    for slide in &document.descriptor.slides {
        // bgRef idx 1001 is the first background style, solidFill phClr,
        // and its colour bg1 maps to lt1, the system window colour.
        assert_eq!(
            slide.background_fill,
            SlideBackgroundFill {
                kind: SlideBackgroundKind::Solid,
                part: Some(MASTER.into()),
                color: Some("#FFFFFF".into()),
                gradient: None,
                image_part: None,
            }
        );
        assert_eq!(slide.background, "#FFFFFF");
        assert!(slide.artwork_parts.is_empty(), "{:?}", slide.artwork_parts);
    }
    // Placeholders are prompts, never artwork.
    assert!(document.descriptor.artwork.is_empty());
    assert!(document.descriptor.capabilities.master_artwork_rendering);
}

#[test]
fn master_logo_and_gradient_draw_beneath_every_slide() {
    let document = branded();
    let artwork = &document.descriptor.artwork[MASTER];
    assert_eq!(
        artwork
            .iter()
            .map(|shape| (shape.name.as_str(), shape.kind.as_str()))
            .collect::<Vec<_>>(),
        [("Logo", "image"), ("Accent bar", "shape")]
    );
    let logo = &artwork[0];
    assert_eq!(logo.anchor.part, MASTER);
    assert_eq!(logo.media_part.as_deref(), Some(LOGO));
    assert!(!logo.geometry_editable && !logo.editable_text);
    assert_eq!(artwork[1].fill.as_deref(), Some("#C0504D"));
    for slide in &document.descriptor.slides {
        assert_eq!(slide.artwork_parts, [MASTER]);
        let fill = &slide.background_fill;
        assert_eq!(fill.kind, SlideBackgroundKind::LinearGradient);
        assert_eq!(fill.part.as_deref(), Some(MASTER));
        let gradient = fill.gradient.as_ref().unwrap();
        assert_eq!((gradient.angle, gradient.scaled), (90.0, false));
        // Stops are sorted; accent1 darkened 25% is PowerPoint's #376092.
        assert_eq!(
            gradient
                .stops
                .iter()
                .map(|stop| (stop.position, stop.color.as_str()))
                .collect::<Vec<_>>(),
            [(0.0, "#376092"), (1.0, "#FFFFFF")]
        );
        assert_eq!(slide.background, "#ffffff");
    }
    let render = document.render(1).unwrap();
    let svg = &render.svg;
    let gradient = svg.find("<linearGradient id=\"slide-background\"").unwrap();
    let logo_at = svg.find(logo.image_data_url.as_deref().unwrap()).unwrap();
    let bar_at = svg.find("fill=\"#C0504D\"").unwrap();
    let title_at = svg.find("id=\"shape-text-0\"").unwrap();
    assert!(gradient < logo_at && logo_at < bar_at && bar_at < title_at);
    // A 90-degree unscaled gradient runs top to bottom across the stage.
    assert!(
        svg.contains(&format!(
            "gradientUnits=\"userSpaceOnUse\" x1=\"360\" y1=\"0\" x2=\"360\" y2=\"{}\"",
            document.descriptor.height
        )),
        "{svg}"
    );
    // Artwork reports no fit; the slide's own text does.
    assert!(render
        .text_fit
        .iter()
        .all(|fit| document.descriptor.slides[1]
            .shapes
            .iter()
            .any(|shape| shape.anchor.shape_id == fit.shape_id)));
    assert!(!render
        .warnings
        .iter()
        .any(|warning| warning.contains("artwork is retained")));
}

#[test]
fn alpha_fill_is_visible_and_composited_over_the_background() {
    let document = open(
        &[(SLIDE, &|source| {
            with_objects(&with_background(source,
            "<p:bgPr><a:solidFill><a:srgbClr val=\"FFFFFF\"/></a:solidFill></p:bgPr>"),
            &bar(81, "Half red", "<a:solidFill><a:srgbClr val=\"FF0000\"><a:alpha val=\"50000\"/></a:srgbClr></a:solidFill>"))
        })],
        &[],
    );
    let band = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.name == "Half red")
        .unwrap();
    assert_eq!(band.fill.as_deref(), Some("#FF000080"));
    let rendered = document.render(0).unwrap();
    assert!(!rendered
        .warnings
        .iter()
        .any(|warning| warning.contains("transform alpha")));
    let png = document.render_png(0, 720).unwrap();
    let image = image::load_from_memory(&png).unwrap().into_rgb8();
    assert_eq!(image.get_pixel(2, 2).0, [255, 127, 127]);
}

#[test]
fn artwork_pictures_are_encoded_once_per_open_whatever_the_slide_count() {
    let one = branded();
    let logo = one.descriptor.artwork[MASTER][0]
        .image_data_url
        .clone()
        .unwrap();
    let duplicated = one
        .apply(&SlidesTransaction {
            base_revision: one.revision().clone(),
            actor: None,
            edits: (0..3)
                .map(|_| SlidesOperation::DuplicateSlide {
                    part: SLIDE2.into(),
                    after: None,
                })
                .collect(),
        })
        .unwrap()
        .0;
    assert_eq!(duplicated.descriptor.slides.len(), 5);
    // Held once in memory whatever the slide count, and never serialized.
    assert_eq!(duplicated.preview_bytes(), one.preview_bytes());
    for document in [&one, &duplicated] {
        let json = serde_json::to_string(&document.descriptor).unwrap();
        assert!(!json.contains(&logo));
    }
    // Five slides spent the image budget as two did: slide 2 has no
    // picture of its own, and the logo counts once.
    let budget = |document: &SlidesDocument| {
        let mut budget = ReadBudget::new();
        let package = Package::open(document.source_bytes(), LIMITS).unwrap();
        let presentation = xml::parse(package.xml("ppt/presentation.xml").unwrap()).unwrap();
        let mut styles = inherit::TextStyles::new(&presentation);
        let mut artwork = artwork::Artwork::new(MAX_DECK_SHAPES);
        for slide in &document.descriptor.slides {
            read_slide(
                &package,
                &slide.part,
                &slide.id,
                &mut styles,
                &mut artwork,
                &mut budget,
                None,
            )
            .unwrap();
        }
        IMAGE_PREVIEW_BUDGET_PIXELS - budget.image_pixels
    };
    assert_eq!(budget(&one), budget(&duplicated));
}

#[test]
fn show_master_shapes_off_hides_artwork_on_a_slide_or_through_its_layout() {
    let hide = |source: &str| source.replacen("<p:sld ", "<p:sld showMasterSp=\"0\" ", 1);
    let layout_bar = |source: &str| {
        with_objects(
            source,
            &bar(
                80,
                "Layout band",
                "<a:solidFill><a:srgbClr val=\"123456\"/></a:solidFill>",
            ),
        )
    };
    let master_bar = |source: &str| {
        with_objects(
            source,
            &bar(
                81,
                "Master band",
                "<a:solidFill><a:srgbClr val=\"654321\"/></a:solidFill>",
            ),
        )
    };
    let document = open(
        &[(MASTER, &master_bar), (LAYOUT, &layout_bar), (SLIDE, &hide)],
        &[],
    );
    assert!(document.descriptor.slides[0].artwork_parts.is_empty());
    assert_eq!(document.descriptor.slides[1].artwork_parts, [MASTER]);
    let svg = document.render(0).unwrap().svg;
    assert!(
        !svg.contains("#654321") && !svg.contains("#123456"),
        "{svg}"
    );

    let hide_layout = |source: &str| {
        layout_bar(source).replacen("<p:sldLayout ", "<p:sldLayout showMasterSp=\"false\" ", 1)
    };
    let document = open(&[(MASTER, &master_bar), (LAYOUT, &hide_layout)], &[]);
    // Slide 1 uses the layout that hides the master's shapes.
    assert_eq!(document.descriptor.slides[0].artwork_parts, [LAYOUT]);
    assert_eq!(document.descriptor.slides[1].artwork_parts, [MASTER]);
    let svg = document.render(0).unwrap().svg;
    assert!(svg.contains("#123456") && !svg.contains("#654321"), "{svg}");
}

#[test]
fn edits_naming_artwork_refuse_as_stale() {
    let document = branded();
    let anchor = document.descriptor.artwork[MASTER][1].anchor.clone();
    for edit in [
        SlidesOperation::SetGeometry {
            anchor: anchor.clone(),
            rect: SlideRect {
                x: 1.0,
                y: 1.0,
                width: 10.0,
                height: 10.0,
                rotation: 0.0,
            },
        },
        SlidesOperation::SetText {
            anchor: anchor.clone(),
            text: "x".into(),
        },
        SlidesOperation::DeleteShape {
            anchor: anchor.clone(),
        },
    ] {
        let error = document
            .apply(&SlidesTransaction {
                base_revision: document.revision().clone(),
                actor: None,
                edits: vec![edit],
            })
            .unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::StaleAnchor, "{error:?}");
        assert!(error.message.contains("read-only"), "{}", error.message);
    }
    // A slide edit keeps the artwork out of its receipt: slides name it.
    let title = document.descriptor.slides[0].shapes[0].anchor.clone();
    let (_, receipt) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: title,
                text: "Branded".into(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.after[0].artwork_parts, [MASTER]);
    let logo = document.descriptor.artwork[MASTER][0]
        .image_data_url
        .as_deref()
        .unwrap();
    assert!(!serde_json::to_string(&receipt).unwrap().contains(logo));
}

#[test]
fn slide_and_layout_backgrounds_win_over_the_master() {
    let solid = |colour: &'static str| {
        move |source: &str| {
            with_background(
                source,
                &format!("<p:bgPr><a:solidFill>{colour}</a:solidFill><a:effectLst/></p:bgPr>"),
            )
        }
    };
    let layout = solid(
        "<a:schemeClr val=\"tx2\"><a:lumMod val=\"20000\"/><a:lumOff val=\"80000\"/></a:schemeClr>",
    );
    let slide = solid("<a:srgbClr val=\"0A0B0C\"/>");
    let document = open(&[(LAYOUT, &layout), (SLIDE2, &slide)], &[]);
    let [first, second] = &document.descriptor.slides[..] else {
        panic!()
    };
    // tx2 maps to dk2 (#1F497D); 80% lighter is PowerPoint's #C6D9F1.
    assert_eq!(
        (
            first.background_fill.part.as_deref(),
            first.background.as_str()
        ),
        (Some(LAYOUT), "#C6D9F1")
    );
    assert_eq!(
        (
            second.background_fill.part.as_deref(),
            second.background.as_str()
        ),
        (Some(SLIDE2), "#0A0B0C")
    );
    assert!(document
        .render(1)
        .unwrap()
        .svg
        .contains("<rect width=\"100%\" height=\"100%\" fill=\"#0A0B0C\"/>"));
}

/// A slide or layout's colour map overridden to the dark variant: bg1 is
/// dk1 (black in report.pptx), tx1 lt1 (white), bg2 dk2 (#1F497D).
fn dark(source: &str) -> String {
    let edited = source.replace(
        "<a:masterClrMapping/>",
        "<a:overrideClrMapping bg1=\"dk1\" tx1=\"lt1\" bg2=\"dk2\" tx2=\"lt2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>",
    );
    assert_ne!(edited, source, "the part has no masterClrMapping");
    edited
}

/// The master's band across the top, filled with the theme's tx1.
fn themed_master_band(source: &str) -> String {
    with_objects(
        source,
        &bar(
            81,
            "Master band",
            "<a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill>",
        ),
    )
}

/// A band of the slide's own at 360 points, filled with the theme's bg2.
fn themed_slide_band(source: &str) -> String {
    with_objects(
        source,
        &bar(
            82,
            "Slide band",
            "<a:solidFill><a:schemeClr val=\"bg2\"/></a:solidFill>",
        )
        .replace("y=\"0\"", "y=\"4572000\""),
    )
}

#[test]
fn a_slide_colour_map_override_remaps_theme_colours() {
    let dark_background = |source: &str| {
        with_background(
            &dark(source),
            "<p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef>",
        )
    };
    let document = open(&[(SLIDE, &dark_background)], &[]);
    assert_eq!(document.descriptor.slides[0].background, "#000000");
    assert_eq!(document.descriptor.slides[1].background, "#FFFFFF");
}

/// A layout's colour map recolours its master's background and artwork and
/// the slide's own objects beneath it, as LibreOffice draws them
/// (artwork-layout-colour-map in the probe evidence).
#[test]
fn a_layout_colour_map_override_recolours_the_master_beneath_it() {
    let hide = |source: &str| source.replacen("<p:sld ", "<p:sld showMasterSp=\"0\" ", 1);
    let document = open(
        &[
            (MASTER, &themed_master_band),
            (LAYOUT, &dark),
            (SLIDE, &themed_slide_band),
        ],
        &[],
    );
    let recoloured = format!("{MASTER}#{LAYOUT}");
    let [first, second] = &document.descriptor.slides[..] else {
        panic!()
    };
    // Slide 1's layout maps bg1 to dk1 and tx1 to lt1; slide 2's keeps the
    // master's map.
    assert_eq!(
        (
            first.background_fill.part.as_deref(),
            first.background.as_str()
        ),
        (Some(MASTER), "#000000")
    );
    assert_eq!(second.background, "#FFFFFF");
    assert_eq!(first.artwork_parts, [recoloured.as_str()]);
    assert_eq!(second.artwork_parts, [MASTER]);
    let band = |key: &str| document.descriptor.artwork[key][0].fill.clone();
    assert_eq!(band(&recoloured).as_deref(), Some("#FFFFFF"));
    assert_eq!(band(MASTER).as_deref(), Some("#000000"));
    // Both copies anchor the master part.
    assert_eq!(
        document.descriptor.artwork[&recoloured][0].anchor.part,
        MASTER
    );
    // The slide's own band, bg2, maps through the layout too.
    let slide_band = first
        .shapes
        .iter()
        .find(|shape| shape.name == "Slide band")
        .unwrap();
    assert_eq!(slide_band.fill.as_deref(), Some("#1F497D"));
    let svg = document.render(0).unwrap().svg;
    assert!(
        svg.contains("<rect width=\"100%\" height=\"100%\" fill=\"#000000\"/>"),
        "{svg}"
    );

    // With the master shown only beneath the recolouring layout, an edit
    // naming its artwork still refuses as read-only.
    let document = open(
        &[
            (MASTER, &themed_master_band),
            (LAYOUT, &dark),
            (SLIDE2, &hide),
        ],
        &[],
    );
    assert_eq!(
        document.descriptor.artwork.keys().collect::<Vec<_>>(),
        [&recoloured]
    );
    let anchor = document.descriptor.artwork[&recoloured][0].anchor.clone();
    let error = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::DeleteShape { anchor }],
        })
        .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor, "{error:?}");
    assert!(error.message.contains("read-only"), "{}", error.message);
}

/// A slide's own colour map recolours its own objects and background but
/// not the master's beneath it, as LibreOffice draws them
/// (artwork-slide-colour-map in the probe evidence).
#[test]
fn a_slide_colour_map_override_leaves_the_master_beneath_it() {
    let document = open(
        &[
            (MASTER, &themed_master_band),
            (SLIDE, &|source| dark(&themed_slide_band(source))),
        ],
        &[],
    );
    let slide = &document.descriptor.slides[0];
    assert_eq!(slide.background, "#FFFFFF");
    assert_eq!(slide.artwork_parts, [MASTER]);
    assert_eq!(
        document.descriptor.artwork[MASTER][0].fill.as_deref(),
        Some("#000000")
    );
    let slide_band = slide
        .shapes
        .iter()
        .find(|shape| shape.name == "Slide band")
        .unwrap();
    assert_eq!(slide_band.fill.as_deref(), Some("#1F497D"));
}

/// A copy of a slide with a background of its own reads as its source: the
/// fill names the copy, and a warning about it names neither.
#[test]
fn a_slide_with_its_own_background_duplicates_and_verifies() {
    let solid = |source: &str| {
        with_background(
            source,
            "<p:bgPr><a:solidFill><a:srgbClr val=\"0A0B0C\"/></a:solidFill><a:effectLst/></p:bgPr>",
        )
    };
    let pattern = |source: &str| {
        with_background(
            source,
            "<p:bgPr><a:pattFill prst=\"pct5\"><a:fgClr><a:srgbClr val=\"000000\"/></a:fgClr><a:bgClr><a:srgbClr val=\"FFFFFF\"/></a:bgClr></a:pattFill><a:effectLst/></p:bgPr>",
        )
    };
    let cases: [(Rewrite, SlideBackgroundKind); 2] = [
        ((SLIDE2, &solid), SlideBackgroundKind::Solid),
        ((SLIDE2, &pattern), SlideBackgroundKind::Unsupported),
    ];
    for (edit, kind) in cases {
        let document = open(&[edit], &[]);
        let source = &document.descriptor.slides[1];
        assert_eq!(source.background_fill.kind, kind);
        assert_eq!(source.background_fill.part.as_deref(), Some(SLIDE2));
        if kind == SlideBackgroundKind::Unsupported {
            assert_eq!(
                source.warnings,
                ["The background of this slide is not drawn (pattern fills are not drawn); the preview shows white"]
            );
        }
        let (copied, receipt) = document
            .apply(&SlidesTransaction {
                base_revision: document.revision().clone(),
                actor: None,
                edits: vec![SlidesOperation::DuplicateSlide {
                    part: SLIDE2.into(),
                    after: None,
                }],
            })
            .unwrap();
        assert!(receipt.verification.passed, "{kind:?}");
        let copy = &copied.descriptor.slides[2];
        assert_eq!(
            copy.background_fill.part.as_deref(),
            Some(copy.part.as_str())
        );
        assert_eq!(copy.background, source.background);
        assert_eq!(copy.warnings, source.warnings);
    }
}

/// Past the deck's artwork budget, a part's artwork is left undrawn with a
/// warning naming it; what came before stays.
#[test]
fn artwork_past_the_deck_budget_is_left_undrawn() {
    let document = open(
        &[
            (MASTER, &themed_master_band),
            (LAYOUT, &|source| {
                with_objects(
                    source,
                    &bar(
                        80,
                        "Layout band",
                        "<a:solidFill><a:srgbClr val=\"123456\"/></a:solidFill>",
                    ),
                )
            }),
        ],
        &[],
    );
    // Opened, both parts fit.
    assert_eq!(
        document.descriptor.slides[0].artwork_parts,
        [MASTER, LAYOUT]
    );
    let package = Package::open(document.source_bytes(), LIMITS).unwrap();
    let presentation = xml::parse(package.xml("ppt/presentation.xml").unwrap()).unwrap();
    let mut styles = inherit::TextStyles::new(&presentation);
    let mut budget = ReadBudget::new();
    // With room for one object, the master's band (read first) fits and the
    // layout's does not.
    let mut artwork = artwork::Artwork::new(1);
    let slide = read_slide(
        &package,
        SLIDE,
        "256",
        &mut styles,
        &mut artwork,
        &mut budget,
        None,
    )
    .unwrap();
    assert_eq!(slide.artwork_parts, [MASTER]);
    let finished = artwork.finish();
    assert_eq!(
        finished.warnings,
        [format!(
            "The artwork of {LAYOUT} is not drawn: the deck's layout and master artwork is past 1 objects"
        )]
    );
    assert_eq!(finished.artwork.keys().collect::<Vec<_>>(), [MASTER]);
}

#[test]
fn a_stretched_picture_background_is_encoded_once_and_drawn_full_stage() {
    let background = |source: &str| {
        with_background(
            source,
            "<p:bgPr><a:blipFill><a:blip r:embed=\"rId900\"/><a:stretch><a:fillRect/></a:stretch></a:blipFill><a:effectLst/></p:bgPr>",
        )
    };
    let document = open(
        &[
            (MASTER, &background),
            (MASTER_RELS, &|source| {
                with_relationship(source, "image", "../media/logo.png")
            }),
        ],
        &[(LOGO, png(16, 9, [10, 120, 60]))],
    );
    let image = &document.descriptor.background_images[LOGO];
    assert!(image.starts_with("data:image/png;base64,"));
    for slide in &document.descriptor.slides {
        assert_eq!(slide.background_fill.kind, SlideBackgroundKind::Image);
        assert_eq!(slide.background_fill.image_part.as_deref(), Some(LOGO));
    }
    // Held once in memory for render, and never serialized.
    assert!(document.preview_bytes() >= image.len());
    let json = serde_json::to_string(&document.descriptor).unwrap();
    assert!(!json.contains(image.as_str()));
    let svg = document.render(0).unwrap().svg;
    assert!(
        svg.contains(&format!(
            "<image width=\"{}\" height=\"{}\" xlink:href=\"{image}\"",
            document.descriptor.width, document.descriptor.height
        )),
        "{svg}"
    );
    // The raster shows the picture's colour at the slide's corner.
    let png = document.render_png(0, 640).unwrap();
    let raster = image::load_from_memory(&png).unwrap().to_rgb8();
    assert_eq!(raster.get_pixel(2, 2).0, [10, 120, 60]);
}

/// Backgrounds the preview cannot draw say why, draw white, and never fail
/// the open.
#[test]
fn unsupported_and_hostile_backgrounds_draw_white_with_a_reason() {
    let many_stops = format!(
        "<p:bgPr><a:gradFill><a:gsLst>{}</a:gsLst><a:lin ang=\"0\" scaled=\"1\"/></a:gradFill><a:effectLst/></p:bgPr>",
        "<a:gs pos=\"0\"><a:srgbClr val=\"000000\"/></a:gs>".repeat(MAX_GRADIENT_STOPS + 1)
    );
    let cases: Vec<(String, &str)> = vec![
        (
            "<p:bgPr><a:gradFill><a:gsLst><a:gs pos=\"0\"><a:srgbClr val=\"000000\"/></a:gs></a:gsLst><a:path path=\"circle\"/></a:gradFill><a:effectLst/></p:bgPr>".into(),
            "radial and shape gradients",
        ),
        (many_stops, "more than 64 stops"),
        (
            "<p:bgPr><a:gradFill><a:gsLst><a:gs pos=\"x\"><a:srgbClr val=\"000000\"/></a:gs></a:gsLst></a:gradFill><a:effectLst/></p:bgPr>".into(),
            "no position",
        ),
        (
            "<p:bgPr><a:solidFill><a:prstClr val=\"black\"/></a:solidFill><a:effectLst/></p:bgPr>".into(),
            "prstClr colours are not resolved",
        ),
        (
            "<p:bgPr><a:solidFill><a:srgbClr val=\"GG0000\"/></a:solidFill><a:effectLst/></p:bgPr>".into(),
            "not six hex digits",
        ),
        (
            "<p:bgPr><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:effectLst/></p:bgPr>".into(),
            "phClr appears outside a style reference",
        ),
        (
            "<p:bgPr><a:pattFill prst=\"pct5\"/><a:effectLst/></p:bgPr>".into(),
            "pattern fills",
        ),
        (
            "<p:bgPr><a:blipFill><a:blip r:embed=\"rId404\"/><a:stretch/></a:blipFill><a:effectLst/></p:bgPr>".into(),
            "linked or missing",
        ),
        (
            "<p:bgPr><a:blipFill><a:blip r:embed=\"rId1\"/><a:tile/></a:blipFill><a:effectLst/></p:bgPr>".into(),
            "tiled pictures",
        ),
        (
            "<p:bgRef idx=\"2\"><a:schemeClr val=\"bg1\"/></p:bgRef>".into(),
            "the colour transform satMod is not applied",
        ),
        (
            "<p:bgRef idx=\"1009\"><a:schemeClr val=\"bg1\"/></p:bgRef>".into(),
            "style reference 1009 names no theme fill",
        ),
        (
            "<p:bgRef><a:schemeClr val=\"bg1\"/></p:bgRef>".into(),
            "no index",
        ),
    ];
    for (background, reason) in cases {
        let edit = |source: &str| with_background(source, &background);
        let document = open(&[(SLIDE, &edit)], &[]);
        let slide = &document.descriptor.slides[0];
        assert_eq!(
            (slide.background_fill.kind, slide.background.as_str()),
            (SlideBackgroundKind::Unsupported, "#ffffff"),
            "{background}"
        );
        assert!(
            slide
                .warnings
                .iter()
                .any(|warning| warning.contains(reason) && warning.contains("of this slide")),
            "{reason}: {:?}",
            slide.warnings
        );
        let render = document.render(0).unwrap();
        assert!(render.svg.contains("fill=\"#ffffff\""));
        assert!(render
            .warnings
            .iter()
            .any(|warning| warning.contains(reason)));
    }
    // Exactly the bound still draws.
    let at_bound = format!(
        "<p:bgPr><a:gradFill><a:gsLst>{}</a:gsLst></a:gradFill><a:effectLst/></p:bgPr>",
        "<a:gs pos=\"0\"><a:srgbClr val=\"000000\"/></a:gs>".repeat(MAX_GRADIENT_STOPS)
    );
    let edit = |source: &str| with_background(source, &at_bound);
    let document = open(&[(SLIDE, &edit)], &[]);
    let fill = &document.descriptor.slides[0].background_fill;
    assert_eq!(fill.kind, SlideBackgroundKind::LinearGradient);
    assert_eq!(
        fill.gradient.as_ref().unwrap().stops.len(),
        MAX_GRADIENT_STOPS
    );
    // A picture background that is not PNG or JPEG, and one over the
    // preview edge, say why too.
    for (bytes, reason) in [
        (b"GIF89a....".to_vec(), "unavailable in the preview"),
        (
            png(
                RESOURCE_LIMITS.max_image_preview_edge_pixels + 1,
                1,
                [0, 0, 0],
            ),
            "px edge",
        ),
    ] {
        let edit = |source: &str| {
            with_background(
                source,
                "<p:bgPr><a:blipFill><a:blip r:embed=\"rId900\"/><a:stretch/></a:blipFill><a:effectLst/></p:bgPr>",
            )
        };
        let document = open(
            &[
                (LAYOUT, &edit),
                (LAYOUT_RELS, &|source| {
                    with_relationship(source, "image", "../media/logo.png")
                }),
            ],
            &[(LOGO, bytes)],
        );
        let slide = &document.descriptor.slides[0];
        assert_eq!(slide.background_fill.kind, SlideBackgroundKind::Unsupported);
        assert!(document.descriptor.background_images.is_empty());
        // An inherited background's warning names the part it sits in.
        assert!(
            slide
                .warnings
                .iter()
                .any(|warning| warning.contains(reason) && warning.contains(LAYOUT)),
            "{:?}",
            slide.warnings
        );
    }
}

/// Artwork that cannot be read or is past a bound is left undrawn with a
/// warning; the deck still opens.
#[test]
fn hostile_artwork_is_left_undrawn_and_never_fails_the_open() {
    let too_many = |source: &str| {
        with_objects(
            source,
            &(0..=MAX_SHAPES_PER_SLIDE)
                .map(|at| bar(1000 + at as u32, "Band", ""))
                .collect::<String>(),
        )
    };
    let duplicate =
        |source: &str| with_objects(source, &format!("{}{}", bar(70, "A", ""), bar(70, "B", "")));
    let missing_picture = |source: &str| with_objects(source, &picture(71, "Logo", "rId900"));
    let missing_rels = |source: &str| with_relationship(source, "image", "../media/missing.png");
    let cases: [(&[Rewrite], &str); 3] = [
        (&[(MASTER, &too_many)], "more than 10000 objects"),
        (&[(MASTER, &duplicate)], "share an id"),
        (
            &[(MASTER, &missing_picture), (MASTER_RELS, &missing_rels)],
            "missing part",
        ),
    ];
    for (edits, reason) in cases {
        let document = open(edits, &[]);
        assert!(document.descriptor.artwork.is_empty());
        assert!(
            document
                .descriptor
                .warnings
                .iter()
                .any(|warning| warning.contains(MASTER) && warning.contains(reason)),
            "{reason}: {:?}",
            document.descriptor.warnings
        );
        assert!(document
            .descriptor
            .slides
            .iter()
            .all(|slide| slide.artwork_parts.is_empty()));
    }
}

#[test]
fn artwork_preview_limits_are_named_objects_and_text() {
    let artwork = |source: &str| {
        with_objects(
            source,
            concat!(
                "<p:grpSp><p:nvGrpSpPr><p:cNvPr id=\"60\" name=\"Emblem\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"100\" cy=\"100\"/></a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id=\"64\" name=\"Motto\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>Since 1901</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp>",
                "<p:sp><p:nvSpPr><p:cNvPr id=\"61\" name=\"Glow bar\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"100\" cy=\"100\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val=\"ABCDEF\"/></a:solidFill><a:effectLst><a:outerShdw blurRad=\"40000\"/></a:effectLst></p:spPr></p:sp>",
                "<p:sp><p:nvSpPr><p:cNvPr id=\"62\" name=\"Folio\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"457200\" y=\"4800600\"/><a:ext cx=\"2286000\" cy=\"228600\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"en-US\"/><a:t>Confidential </a:t></a:r><a:fld id=\"{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}\" type=\"slidenum\"><a:rPr lang=\"en-US\"/><a:t>7</a:t></a:fld></a:p></p:txBody></p:sp>",
                "<p:sp><p:nvSpPr><p:cNvPr id=\"63\" name=\"Hidden\" hidden=\"1\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"100\" cy=\"100\"/></a:xfrm></p:spPr></p:sp>",
            ),
        )
    };
    let document = open(&[(MASTER, &artwork)], &[]);
    let shapes = &document.descriptor.artwork[MASTER];
    assert_eq!(
        shapes
            .iter()
            .map(|shape| shape.name.as_str())
            .collect::<Vec<_>>(),
        ["Emblem", "Glow bar", "Folio"]
    );
    // Search reads slides only, so artwork keeps no retained text.
    assert_eq!(shapes[0].retained_text, "");
    let render = document.render(0).unwrap();
    for expected in [
        "Group 'Emblem' in the slide master artwork is retained and not drawn",
        "'Glow bar' in the slide master artwork has effects",
        "'Folio' in the slide master artwork shows its fields' stored text",
    ] {
        assert!(
            render
                .warnings
                .iter()
                .any(|warning| warning.contains(expected)),
            "{expected}: {:?}",
            render.warnings
        );
    }
    // A group whose transform has a box but no child space stays retained;
    // artwork draws no placeholder box for it, as it would on a slide. The
    // bar and folio draw.
    assert!(document.descriptor.artwork[MASTER][0].rect.is_some());
    assert!(document.descriptor.artwork[MASTER][0].members.is_empty());
    assert!(!render.svg.contains("Emblem"));
    assert!(render.svg.contains("fill=\"#ABCDEF\""));
    assert!(render.svg.contains("<g id=\"artwork-text-2\">"));
    assert!(render.svg.contains(">Confidential </tspan><tspan"));
}

#[test]
fn slide_object_fills_resolve_theme_colours_or_say_why_not() {
    let fills = |source: &str| {
        with_objects(
            source,
            &format!(
                "{}{}{}",
                bar(
                    50,
                    "Themed",
                    "<a:solidFill><a:schemeClr val=\"bg1\"><a:lumMod val=\"85000\"/></a:schemeClr></a:solidFill>"
                ),
                bar(
                    51,
                    "Tinted",
                    "<a:solidFill><a:schemeClr val=\"accent1\"><a:tint val=\"50000\"/></a:schemeClr></a:solidFill>"
                ),
                bar(
                    52,
                    "Saturated",
                    "<a:solidFill><a:schemeClr val=\"accent1\"><a:satMod val=\"200000\"/></a:schemeClr></a:solidFill>"
                ),
            ),
        )
    };
    let document = open(&[(SLIDE, &fills)], &[]);
    let shape = |name| {
        document.descriptor.slides[0]
            .shapes
            .iter()
            .find(|shape| shape.name == name)
            .unwrap()
    };
    // Background 1 darkened 15% is PowerPoint's #D9D9D9.
    assert_eq!(shape("Themed").fill.as_deref(), Some("#D9D9D9"));
    // Accent 1 tinted 50% in linear RGB is LibreOffice's #C2CCE1.
    assert_eq!(shape("Tinted").fill.as_deref(), Some("#C2CCE1"));
    assert_eq!(shape("Saturated").fill, None);
    assert!(
        shape("Saturated")
            .warnings
            .iter()
            .any(|warning| warning.contains("satMod is not applied")),
        "{:?}",
        shape("Saturated").warnings
    );
    // The slide's own objects stay editable.
    assert!(shape("Themed").geometry_editable);
}

#[test]
fn lighter_accent_matches_powerpoint_swatch() {
    let lighter = |source: &str| {
        with_objects(
            source,
            &bar(
                52,
                "Lighter",
                "<a:solidFill><a:schemeClr val=\"accent1\"><a:lumMod val=\"60000\"/><a:lumOff val=\"40000\"/></a:schemeClr></a:solidFill>",
            ),
        )
    };
    let document = open(&[(SLIDE, &lighter)], &[]);
    let lighter = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.name == "Lighter")
        .unwrap();
    assert_eq!(lighter.fill.as_deref(), Some("#95B3D7"));
}

/// With `GLASSSLIDES_PREVIEW_OUTPUT` set, writes the decks
/// `fixtures/slides/libreoffice_artwork_probe.py` compares, each with its
/// first slide's preview SVG and a 1440-pixel raster (two pixels a point).
/// Each case sits on the first slide, the one LibreOffice rasterises.
#[test]
fn artwork_decks_export_for_the_libreoffice_probe() {
    let band = |id, name: &str, colour: &str, y: &str| {
        bar(
            id,
            name,
            &format!("<a:solidFill><a:srgbClr val=\"{colour}\"/></a:solidFill>"),
        )
        .replace("y=\"0\"", &format!("y=\"{y}\""))
    };
    let hide_slide = |source: &str| source.replacen("<p:sld ", "<p:sld showMasterSp=\"0\" ", 1);
    let master_band = |source: &str| with_objects(source, &band(81, "Master band", "654321", "0"));
    let layout_band = |source: &str| {
        with_objects(source, &band(80, "Layout band", "123456", "457200")).replacen(
            "<p:sldLayout ",
            "<p:sldLayout showMasterSp=\"0\" ",
            1,
        )
    };
    let layout_background = |source: &str| {
        with_background(
            source,
            "<p:bgPr><a:solidFill><a:schemeClr val=\"tx2\"><a:lumMod val=\"20000\"/><a:lumOff val=\"80000\"/></a:schemeClr></a:solidFill><a:effectLst/></p:bgPr>",
        )
    };
    let picture_background = |source: &str| {
        with_background(
            source,
            "<p:bgPr><a:blipFill><a:blip r:embed=\"rId900\"/><a:stretch><a:fillRect/></a:stretch></a:blipFill><a:effectLst/></p:bgPr>",
        )
    };
    let picture_rels = |source: &str| with_relationship(source, "image", "../media/logo.png");
    let oblique = |scaled: &'static str| {
        move |source: &str| {
            with_background(
                source,
                &format!("<p:bgPr><a:gradFill><a:gsLst><a:gs pos=\"0\"><a:srgbClr val=\"000000\"/></a:gs><a:gs pos=\"100000\"><a:srgbClr val=\"FFFFFF\"/></a:gs></a:gsLst><a:lin ang=\"2700000\" scaled=\"{scaled}\"/></a:gradFill><a:effectLst/></p:bgPr>"),
            )
        }
    };
    let themed = |source: &str| {
        with_objects(
            source,
            &bar(
                50,
                "Themed",
                "<a:solidFill><a:schemeClr val=\"bg1\"><a:lumMod val=\"85000\"/></a:schemeClr></a:solidFill>",
            ),
        )
    };
    let decks = [
        ("artwork-branded.pptx", branded()),
        (
            "artwork-hidden-on-slide.pptx",
            open(&[(MASTER, &master_band), (SLIDE, &hide_slide)], &[]),
        ),
        (
            "artwork-layout-hides-master.pptx",
            open(&[(MASTER, &master_band), (LAYOUT, &layout_band)], &[]),
        ),
        (
            "artwork-layout-background.pptx",
            open(&[(LAYOUT, &layout_background)], &[]),
        ),
        (
            "artwork-picture-background.pptx",
            open(
                &[(MASTER, &picture_background), (MASTER_RELS, &picture_rels)],
                &[(LOGO, png(16, 9, [10, 120, 60]))],
            ),
        ),
        (
            "artwork-gradient-45.pptx",
            open(&[(MASTER, &oblique("0"))], &[]),
        ),
        (
            "artwork-gradient-45-scaled.pptx",
            open(&[(MASTER, &oblique("1"))], &[]),
        ),
        ("artwork-themed-fill.pptx", open(&[(SLIDE, &themed)], &[])),
        (
            "artwork-layout-colour-map.pptx",
            open(
                &[
                    (MASTER, &themed_master_band),
                    (LAYOUT, &dark),
                    (SLIDE, &themed_slide_band),
                ],
                &[],
            ),
        ),
        (
            "artwork-slide-colour-map.pptx",
            open(
                &[
                    (MASTER, &themed_master_band),
                    (SLIDE, &|source| dark(&themed_slide_band(source))),
                ],
                &[],
            ),
        ),
    ];
    for (name, document) in &decks {
        // Every case renders; the probe compares what it draws.
        let png = document.render_png(0, 1440).unwrap();
        export(name, document);
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::write(path.with_extension("png"), png).unwrap();
        }
    }
}

/// A table in layout artwork reads as a table and draws its cells beneath
/// the slide's own objects, but stays read-only artwork: it is not one of
/// the slide's objects, no cell of it is editable, search does not find it
/// and it reports no fit.
#[test]
fn a_layout_table_draws_beneath_the_slide_and_is_not_selectable() {
    let table = "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"70\" name=\"Layout table\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"457200\" y=\"4572000\"/><a:ext cx=\"2743200\" cy=\"274320\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w=\"1371600\"/><a:gridCol w=\"1371600\"/></a:tblGrid><a:tr h=\"274320\"><a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Confidential</a:t></a:r></a:p></a:txBody><a:tcPr><a:solidFill><a:srgbClr val=\"2E4057\"/></a:solidFill></a:tcPr></a:tc><a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Draft</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>";
    let document = open(&[(LAYOUT, &|source| with_objects(source, table))], &[]);
    let slide = &document.descriptor.slides[0];
    assert_eq!(slide.artwork_parts, [LAYOUT]);
    let artwork = &document.descriptor.artwork[LAYOUT];
    let frame = artwork
        .iter()
        .find(|shape| shape.name == "Layout table")
        .unwrap();
    assert_eq!(frame.kind, "table", "{:?}", frame.warnings);
    assert_eq!(frame.opaque_kind, None);
    // Its cells are artwork too: set_table_cell_text cannot rewrite them.
    assert!(frame
        .table
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .all(|cell| !cell.editable_text));
    assert!(!frame.geometry_editable && !frame.editable_text);
    assert_eq!(frame.retained_text, "");
    assert!(slide
        .shapes
        .iter()
        .all(|shape| shape.name != "Layout table"));
    assert!(document.search("Confidential", 10).is_empty());

    let render = document.render(0).unwrap();
    let svg = &render.svg;
    let fill_at = svg
        .find("fill=\"#2E4057\"")
        .expect("the cell fill is drawn");
    let text_at = svg
        .find("<g id=\"artwork-0-cell-0-0-text\">")
        .expect("the cell text is drawn with artwork ids");
    assert!(svg.contains(">Confidential<"), "{svg}");
    let title_at = svg.find("id=\"shape-text-0\"").unwrap();
    assert!(fill_at < text_at && text_at < title_at, "{svg}");
    assert!(svg.contains(">Draft<"), "{svg}");
    assert!(render.text_fit.iter().all(|fit| slide
        .shapes
        .iter()
        .any(|shape| shape.anchor.shape_id == fit.shape_id)));
}
