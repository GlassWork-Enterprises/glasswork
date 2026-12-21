//! The unmappable-object inventory and macro detection (`inventory.rs`).
use super::limits::MAX_XML_DEPTH;
use super::*;
use crate::opc_package::{save_patched, PartPatches};
use SlidesOpaqueKind as Kind;

const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
const SLIDE1: &str = "ppt/slides/slide1.xml";
const SLIDE2: &str = "ppt/slides/slide2.xml";
const CONTENT_TYPES: &str = "[Content_Types].xml";
const PRESENTATION_RELS: &str = "ppt/_rels/presentation.xml.rels";
const PPTX_MAIN: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
const PPTM_MAIN: &str = "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml";
const VBA_RELATIONSHIP: &str = "http://schemas.microsoft.com/office/2006/relationships/vbaProject";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";

type Rewrite<'a> = (&'a str, &'a dyn Fn(&str) -> String);
/// A case name, the parts it rewrites and adds, and the `has_macros`, macro
/// wiring and VBA warnings (substrings, in order) the deck must report.
type MacroCase<'a> = (
    &'a str,
    Vec<Rewrite<'a>>,
    &'a [(&'a str, &'a [u8])],
    bool,
    SlidesMacroInfo,
    Vec<String>,
);

/// report.pptx with parts rewritten (each rewrite must change its part) and
/// parts added.
fn report_with(rewrites: &[Rewrite], added: &[(&str, &[u8])]) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let mut patches = PartPatches::new();
    for (part, rewrite) in rewrites {
        let source = package.xml(part).unwrap();
        let rewritten = rewrite(source);
        assert_ne!(rewritten, source, "the {part} rewrite matched nothing");
        patches.insert((*part).into(), Some(rewritten.into_bytes()));
    }
    for (part, bytes) in added {
        patches.insert((*part).into(), Some(bytes.to_vec()));
    }
    save_patched(REPORT, &patches).unwrap()
}

/// `objects` appended to report.pptx slide 2's shape tree.
fn slide2_with(objects: &str) -> SlidesDocument {
    let append = |source: &str| source.replace("</p:spTree>", &format!("{objects}</p:spTree>"));
    SlidesDocument::open(report_with(&[(SLIDE2, &append)], &[])).unwrap()
}

fn named<'a>(slide: &'a Slide, name: &str) -> &'a SlideShape {
    slide
        .shapes
        .iter()
        .find(|shape| shape.name == name)
        .unwrap_or_else(|| panic!("no shape named {name}"))
}

const XFRM: &str = r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="457200"/></a:xfrm>"#;

fn frame(id: u32, name: &str, uri: &str) -> String {
    format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{name}"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="457200"/></p:xfrm><a:graphic><a:graphicData uri="{uri}"/></a:graphic></p:graphicFrame>"#
    )
}

fn shape(id: u32, name: &str, geometry: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{XFRM}{geometry}</p:spPr></p:sp>"#
    )
}

fn picture(id: u32, name: &str, properties: &str, fill: &str) -> String {
    format!(
        r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="{name}"/><p:cNvPicPr/><p:nvPr>{properties}</p:nvPr></p:nvPicPr><p:blipFill>{fill}</p:blipFill><p:spPr>{XFRM}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#
    )
}

/// `mc:AlternateContent` whose choice holds `inner`, with the picture
/// fallback PowerPoint writes beside it.
fn alternate(id: u32, requires: &str, inner: &str) -> String {
    format!(
        r#"<mc:AlternateContent xmlns:mc="{MC}"><mc:Choice Requires="{requires}">{inner}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
        picture(id, "Fallback", "", "")
    )
}

/// report.pptx: slide 2's table reads as a table, not an unmappable
/// object, and is drawn as one; every shape carries an opaque kind exactly
/// when it is `retained_opaque`. Its stray `vbaProject.bin` is no macro
/// project.
#[test]
fn report_table_is_read_not_retained_and_its_unreferenced_vba_part_is_no_macro_project() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let descriptor = document.descriptor();
    let table = named(&descriptor.slides[1], "Table 2");
    assert_eq!(table.kind, "table");
    assert_eq!(table.opaque_kind, None);
    assert!(table
        .warnings
        .iter()
        .all(|warning| !warning.contains("is retained")));
    let render = document.render(1).unwrap();
    assert!(
        !render.svg.contains("Table 2 (Table, retained)"),
        "{}",
        render.svg
    );

    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["Body".into()],
        notes: vec![],
    }])
    .unwrap();
    for document in [&document, &created] {
        for shape in document
            .descriptor()
            .slides
            .iter()
            .flat_map(|slide| &slide.shapes)
        {
            assert_eq!(
                shape.opaque_kind.is_some(),
                shape.kind == "retained_opaque",
                "{shape:?}"
            );
        }
    }

    assert!(!descriptor.has_macros);
    assert_eq!(
        descriptor.macros,
        SlidesMacroInfo {
            macro_enabled_content_type: false,
            vba_relationship: None,
            unresolved_vba_target: None,
            vba_parts: vec!["ppt/vbaProject.bin".into()],
        }
    );
    let unreferenced =
        "ppt/vbaProject.bin looks like a VBA project, but the presentation does not reference it";
    assert!(descriptor
        .warnings
        .iter()
        .any(|warning| warning.starts_with(unreferenced)));
    assert!(!created.descriptor().has_macros);
    assert!(created.descriptor().macros.vba_parts.is_empty());
}

#[test]
fn each_unmappable_kind_classifies_from_synthetic_xml() {
    const A14: &str = "http://schemas.microsoft.com/office/drawing/2010/main";
    const MATH: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
    let equation = format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="30" name="Equation"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr>{XFRM}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a14:m xmlns:a14="{A14}"><m:oMathPara xmlns:m="{MATH}"><m:oMath><m:r><m:t>x=1</m:t></m:r></m:oMath></m:oMathPara></a14:m></a:p></p:txBody></p:sp>"#
    );
    let ink = format!(
        r#"<p:contentPart xmlns:p14="{P14}" p14:bwMode="auto" r:id="rIdInk"><p14:nvContentPartPr><p14:cNvPr id="31" name="Ink"/><p14:cNvContentPartPr/><p14:nvPr/></p14:nvContentPartPr><p14:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></p14:xfrm></p:contentPart>"#
    );
    let group = format!(
        // Without a child space the reader cannot place its members, so the
        // group stays retained (`groups_tests` covers groups it draws).
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="40" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm></p:grpSpPr>{}</p:grpSp>"#,
        shape(
            41,
            "Member",
            r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#
        )
    );
    let connector = format!(
        r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="42" name="Connector"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr>{XFRM}<a:prstGeom prst="line"><a:avLst/></a:prstGeom></p:spPr></p:cxnSp>"#
    );
    let bare_media = format!(
        r#"<p:extLst><p:ext uri="{{DAA4B4D4-6D71-4841-9C94-3DE7FCFB9230}}"><p14:media xmlns:p14="{P14}" r:embed="rIdMedia"/></p:ext></p:extLst>"#
    );
    let objects = [
        frame(
            20,
            "Diagram",
            "http://schemas.openxmlformats.org/drawingml/2006/diagram",
        ),
        frame(
            21,
            "Chart",
            "http://schemas.openxmlformats.org/drawingml/2006/chart",
        ),
        frame(
            22,
            "Strict chart",
            "http://purl.oclc.org/ooxml/drawingml/chart",
        ),
        frame(
            23,
            "Embedded",
            "http://schemas.openxmlformats.org/presentationml/2006/ole",
        ),
        frame(24, "Widget", "urn:example:widget"),
        // A table frame without a grid the reader can map.
        frame(
            25,
            "Gridless table",
            "http://schemas.openxmlformats.org/drawingml/2006/table",
        ),
        alternate(30, "a14", &equation),
        alternate(31, "p14", &ink),
        alternate(
            32,
            "am3d",
            &frame(
                32,
                "Model",
                "http://schemas.microsoft.com/office/drawing/2017/model3d",
            ),
        ),
        alternate(
            33,
            "cx1",
            &frame(
                33,
                "Waterfall",
                "http://schemas.microsoft.com/office/drawing/2014/chartex",
            ),
        ),
        alternate(
            34,
            "pslz",
            &frame(
                34,
                "Zoom",
                "http://schemas.microsoft.com/office/powerpoint/2016/slidezoom",
            ),
        ),
        group,
        connector,
        shape(
            43,
            "Freeform",
            r#"<a:custGeom><a:avLst/><a:gdLst/><a:pathLst><a:path w="10" h="10"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="10" y="10"/></a:lnTo></a:path></a:pathLst></a:custGeom>"#,
        ),
        shape(
            44,
            "Arrow",
            r#"<a:prstGeom prst="rightArrow"><a:avLst/></a:prstGeom>"#,
        ),
        shape(
            45,
            "Oval",
            r#"<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>"#,
        ),
        picture(50, "Sound", r#"<a:audioFile r:link="rIdAudio"/>"#, ""),
        picture(51, "Linked picture", "", r#"<a:blip r:link="rIdLinked"/>"#),
        picture(52, "Bare media", &bare_media, ""),
        r#"<p:extObject><p:nvPr><p:cNvPr id="53" name="Mystery"/></p:nvPr></p:extObject>"#.into(),
    ];
    let document = slide2_with(&objects.concat());
    let slide = &document.descriptor().slides[1];
    for (name, kind) in [
        ("Diagram", Some(Kind::SmartArt)),
        ("Chart", Some(Kind::Chart)),
        ("Strict chart", Some(Kind::Chart)),
        ("Embedded", Some(Kind::OleObject)),
        ("Widget", Some(Kind::Unknown)),
        ("Gridless table", Some(Kind::Table)),
        ("Equation", Some(Kind::Equation)),
        ("Ink", Some(Kind::Ink)),
        ("Model", Some(Kind::Model3d)),
        ("Waterfall", Some(Kind::Chart)),
        ("Zoom", Some(Kind::AlternateContent)),
        ("Group", Some(Kind::Group)),
        ("Connector", Some(Kind::Connector)),
        ("Freeform", Some(Kind::CustomGeometry)),
        ("Arrow", Some(Kind::UnsupportedPresetGeometry)),
        ("Oval", None),
        ("Sound", Some(Kind::Audio)),
        ("Linked picture", Some(Kind::Image)),
        ("Bare media", Some(Kind::Unknown)),
        ("Mystery", Some(Kind::Unknown)),
        ("Title 1", None),
        ("TextBox 3", None),
    ] {
        let shape = named(slide, name);
        assert_eq!(shape.opaque_kind, kind, "{name}");
        assert_eq!(shape.kind == "retained_opaque", kind.is_some(), "{name}");
        if let Some(kind) = kind {
            let warnings = shape
                .warnings
                .iter()
                .filter(|warning| warning.contains(" is retained"))
                .collect::<Vec<_>>();
            assert_eq!(warnings.len(), 1, "{name}: {:?}", shape.warnings);
            assert!(
                warnings[0].starts_with(kind.label("")) || kind == Kind::Unknown,
                "{name}: {warnings:?}"
            );
        }
    }
    // An unknown object is named by its XML element.
    assert!(named(slide, "Mystery").warnings[0].starts_with("p:extObject is retained"));
    assert_eq!(
        named(slide, "Group").warnings[..2],
        [
            "'Group' is not previewed as a group: its transform has no child space (chOff)",
            "Group is retained without a preview; its members cannot be edited here"
        ]
    );
    let render = document.render(1).unwrap();
    for label in [
        "Diagram (SmartArt, retained)",
        "Ink (Ink, retained)",
        "Zoom (Alternate content, retained)",
    ] {
        assert!(render.svg.contains(label), "missing {label}");
    }

    // A video keeps its poster frame as the preview, but is no image.
    let video = |source: &str| {
        source.replace(
            r#"name="Picture 4" descr="image.png"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/>"#,
            r#"name="Picture 4" descr="image.png"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr><a:videoFile r:link="rIdVideo"/></p:nvPr>"#,
        )
    };
    let document = SlidesDocument::open(report_with(&[(SLIDE1, &video)], &[])).unwrap();
    let clip = named(&document.descriptor().slides[0], "Picture 4");
    assert_eq!(
        (clip.kind.as_str(), clip.opaque_kind),
        ("retained_opaque", Some(Kind::Video))
    );
    assert!(
        clip.image_data_url.is_some(),
        "the poster frame stays the preview"
    );
    assert!(clip.warnings[0].contains("cannot be played"));
}

/// VBA counts as macros only when the presentation's `vbaProject`
/// relationship reaches a part, whatever that part is named and however the
/// target spells it; a stray `vbaProject.bin` or broken wiring warns
/// instead, and a macro-enabled deck with broken wiring fails closed.
#[test]
fn macros_are_detected_from_package_wiring_not_file_names() {
    let content_type =
        |content_type: &'static str| move |source: &str| source.replace(PPTX_MAIN, content_type);
    let relationship = |target: &'static str, mode: &'static str| {
        move |source: &str| {
            source.replace(
                "</Relationships>",
                &format!(
                    r#"<Relationship Id="rIdVba" Type="{VBA_RELATIONSHIP}" Target="{target}"{mode}/></Relationships>"#
                ),
            )
        }
    };
    let macro_enabled = content_type(PPTM_MAIN);
    let wired = relationship("vbaProject.bin", "");
    let upper_case = relationship("VBAPROJECT.BIN", "");
    let percent_encoded = relationship("vba%50roject.bin", "");
    let renamed = relationship("macros/project.bin", "");
    let missing = relationship("macros/missing.bin", "");
    let escaping = relationship("../../vbaProject.bin", "");
    let external = relationship("file:///tmp/vbaProject.bin", r#" TargetMode="External""#);
    let unreferenced = |part: &str| {
        format!("{part} looks like a VBA project, but the presentation does not reference it")
    };
    let unresolved_as_macros = "could not resolve to a part of this package; the content type is macro-enabled, so the deck is treated as carrying macros";
    let unresolved = "could not resolve to a part of this package; the content type is not macro-enabled, so the deck is treated as carrying no macros";
    let not_macro_enabled = "but its content type is not macro-enabled";
    let reaches = |part: &str, macro_enabled_content_type: bool| SlidesMacroInfo {
        macro_enabled_content_type,
        vba_relationship: Some(part.into()),
        unresolved_vba_target: None,
        vba_parts: vec![part.into()],
    };
    let reaches_nothing =
        |target: Option<&str>, macro_enabled_content_type: bool| SlidesMacroInfo {
            macro_enabled_content_type,
            vba_relationship: None,
            unresolved_vba_target: target.map(Into::into),
            vba_parts: vec!["ppt/vbaProject.bin".into()],
        };
    let cases: [MacroCase; 10] = [
        (
            "a macro-enabled deck that references its project",
            vec![(CONTENT_TYPES, &macro_enabled), (PRESENTATION_RELS, &wired)],
            &[],
            true,
            reaches("ppt/vbaProject.bin", true),
            vec![],
        ),
        (
            "a target that differs from the part name only in case",
            vec![
                (CONTENT_TYPES, &macro_enabled),
                (PRESENTATION_RELS, &upper_case),
            ],
            &[],
            true,
            reaches("ppt/vbaProject.bin", true),
            vec![],
        ),
        (
            "a percent-encoded target",
            vec![
                (CONTENT_TYPES, &macro_enabled),
                (PRESENTATION_RELS, &percent_encoded),
            ],
            &[],
            true,
            reaches("ppt/vbaProject.bin", true),
            vec![],
        ),
        (
            "a project referenced from a .pptx content type",
            vec![(PRESENTATION_RELS, &wired)],
            &[],
            true,
            reaches("ppt/vbaProject.bin", false),
            vec![not_macro_enabled.into()],
        ),
        (
            "a renamed project, beside a stray vbaProject.bin",
            vec![
                (CONTENT_TYPES, &macro_enabled),
                (PRESENTATION_RELS, &renamed),
            ],
            &[("ppt/macros/project.bin", b"inert".as_slice())],
            true,
            SlidesMacroInfo {
                macro_enabled_content_type: true,
                vba_relationship: Some("ppt/macros/project.bin".into()),
                unresolved_vba_target: None,
                vba_parts: vec!["ppt/macros/project.bin".into(), "ppt/vbaProject.bin".into()],
            },
            vec![unreferenced("ppt/vbaProject.bin")],
        ),
        (
            "a macro-enabled content type with nothing wired",
            vec![(CONTENT_TYPES, &macro_enabled)],
            &[],
            false,
            reaches_nothing(None, true),
            vec![unreferenced("ppt/vbaProject.bin")],
        ),
        (
            "a macro-enabled deck whose relationship reaches no part",
            vec![
                (CONTENT_TYPES, &macro_enabled),
                (PRESENTATION_RELS, &missing),
            ],
            &[],
            true,
            reaches_nothing(Some("macros/missing.bin"), true),
            vec![
                unresolved_as_macros.into(),
                unreferenced("ppt/vbaProject.bin"),
            ],
        ),
        (
            "a relationship to a missing part",
            vec![(PRESENTATION_RELS, &missing)],
            &[],
            false,
            reaches_nothing(Some("macros/missing.bin"), false),
            vec![unresolved.into(), unreferenced("ppt/vbaProject.bin")],
        ),
        (
            "a relationship that escapes the package",
            vec![(PRESENTATION_RELS, &escaping)],
            &[],
            false,
            reaches_nothing(Some("../../vbaProject.bin"), false),
            vec![unresolved.into(), unreferenced("ppt/vbaProject.bin")],
        ),
        (
            "an external relationship",
            vec![(PRESENTATION_RELS, &external)],
            &[],
            false,
            reaches_nothing(Some("file:///tmp/vbaProject.bin"), false),
            vec![unresolved.into(), unreferenced("ppt/vbaProject.bin")],
        ),
    ];
    for (case, rewrites, added, has_macros, macros, expected) in cases {
        let document = SlidesDocument::open(report_with(&rewrites, added))
            .unwrap_or_else(|error| panic!("{case}: {error:?}"));
        let descriptor = document.descriptor();
        assert_eq!(descriptor.macros, macros, "{case}");
        assert_eq!(descriptor.has_macros, has_macros, "{case}");
        let vba_warnings: Vec<&String> = descriptor
            .warnings
            .iter()
            .filter(|warning| warning.contains("VBA project"))
            .collect();
        assert_eq!(
            vba_warnings.len(),
            expected.len(),
            "{case}: {vba_warnings:?}"
        );
        for (warning, expected) in vba_warnings.iter().zip(&expected) {
            assert!(warning.contains(expected.as_str()), "{case}: {warning}");
        }
        // No warning states a verdict the flag contradicts.
        assert!(
            !descriptor.has_macros
                || !vba_warnings
                    .iter()
                    .any(|warning| warning.contains("carrying no macros")),
            "{case}: {vba_warnings:?}"
        );
    }
}

#[test]
fn the_package_format_comes_from_the_presentation_content_type_not_a_name() {
    let declared = |content_type: &str| {
        let content_type = content_type.to_owned();
        let rewrite = move |source: &str| source.replace(PPTX_MAIN, &content_type);
        SlidesDocument::open(report_with(&[(CONTENT_TYPES, &rewrite)], &[]))
            .unwrap()
            .format()
    };
    assert_eq!(
        SlidesDocument::open(REPORT.to_vec()).unwrap().format(),
        Some(SlidesFormat::Pptx)
    );
    assert_eq!(declared(PPTM_MAIN), Some(SlidesFormat::Pptm));
    // Content types compare case-insensitively.
    assert_eq!(
        declared(&PPTM_MAIN.to_ascii_uppercase()),
        Some(SlidesFormat::Pptm)
    );
    assert_eq!(
        declared("application/vnd.openxmlformats-officedocument.presentationml.template.main+xml"),
        Some(SlidesFormat::Potx)
    );
    // Types GlassSlides opens but does not save under their own extension.
    for unsaved in [
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
        "application/vnd.ms-powerpoint.template.macroEnabled.main+xml",
        "application/xml",
    ] {
        assert_eq!(declared(unsaved), None, "{unsaved}");
    }
    let extensions: Vec<_> = [SlidesFormat::Pptx, SlidesFormat::Pptm, SlidesFormat::Potx]
        .map(SlidesFormat::extension)
        .into();
    assert_eq!(extensions, ["pptx", "pptm", "potx"]);
    // A created deck is a .pptx.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: Vec::new(),
        notes: Vec::new(),
    }])
    .unwrap();
    assert_eq!(created.format(), Some(SlidesFormat::Pptx));
}

/// A macro-enabled deck edits like a .pptx: the save keeps its content type,
/// its project relationship and the project's bytes. The fixture's project is
/// placeholder bytes, not a real VBA project.
#[test]
fn editing_a_macro_enabled_deck_keeps_its_vba_project_byte_identical() {
    let macro_enabled = |source: &str| source.replace(PPTX_MAIN, PPTM_MAIN);
    let wired = |source: &str| {
        source.replace(
            "</Relationships>",
            &format!(
                r#"<Relationship Id="rIdVba" Type="{VBA_RELATIONSHIP}" Target="vbaProject.bin"/></Relationships>"#
            ),
        )
    };
    let source = report_with(
        &[(CONTENT_TYPES, &macro_enabled), (PRESENTATION_RELS, &wired)],
        &[],
    );
    let document = SlidesDocument::open(source.clone()).unwrap();
    assert!(document.descriptor.has_macros);
    let shape = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Revenue increased"))
        .unwrap();
    let (result, receipt) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: shape.anchor.clone(),
                text: "Edited in a macro-enabled deck".into(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(result.descriptor.has_macros);
    assert_eq!(
        result.shape(&shape.anchor).unwrap().text(),
        "Edited in a macro-enabled deck"
    );
    let before = Package::open(&source, LIMITS).unwrap();
    let after = Package::open(result.source_bytes(), LIMITS).unwrap();
    assert!(after.part("ppt/vbaProject.bin").is_some());
    for part in ["ppt/vbaProject.bin", CONTENT_TYPES, PRESENTATION_RELS] {
        assert_eq!(after.part(part), before.part(part), "{part} changed");
    }
}

/// The content types part is newly parsed: its XML bounds hold, and a
/// package without one is refused rather than read as macro-free.
/// Classification never walks into a group or a nested alternate content.
#[test]
fn inventory_input_is_bounded_and_fails_closed() {
    let deep = |source: &str| {
        source.replace(
            "</Types>",
            &format!(
                "{}{}</Types>",
                "<x>".repeat(MAX_XML_DEPTH),
                "</x>".repeat(MAX_XML_DEPTH)
            ),
        )
    };
    let error = SlidesDocument::open(report_with(&[(CONTENT_TYPES, &deep)], &[])).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::LimitExceeded, "{error:?}");
    assert!(
        error.message.contains(&MAX_XML_DEPTH.to_string()),
        "{error:?}"
    );

    let without = save_patched(REPORT, &PartPatches::from([(CONTENT_TYPES.into(), None)])).unwrap();
    let error = SlidesDocument::open(without).unwrap_err();
    assert_eq!(
        error.kind,
        SlidesErrorKind::Opc(crate::opc_package::OpcErrorKind::MissingPart),
        "{error:?}"
    );

    // A group nested near the depth limit is one object; a chart inside a
    // nested alternate content does not make its outer wrapper a chart.
    let nesting = MAX_XML_DEPTH - 16;
    let groups: String = (0..nesting)
        .map(|level| {
            format!(
                r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{}" name="Level {level}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>"#,
                100 + level
            )
        })
        .collect();
    let nested_groups = format!(
        "{groups}{}{}",
        frame(
            99,
            "Buried chart",
            "http://schemas.openxmlformats.org/drawingml/2006/chart"
        ),
        "</p:grpSp>".repeat(nesting)
    );
    let nested_alternate = alternate(
        60,
        "p14",
        &alternate(
            61,
            "cx1",
            &frame(
                62,
                "Inner chart",
                "http://schemas.microsoft.com/office/drawing/2014/chartex",
            ),
        ),
    );
    let document = slide2_with(&format!("{nested_groups}{nested_alternate}"));
    let slide = &document.descriptor().slides[1];
    assert_eq!(
        slide.shapes.len(),
        5,
        "{:?}",
        slide
            .shapes
            .iter()
            .map(|shape| &shape.name)
            .collect::<Vec<_>>()
    );
    assert_eq!(named(slide, "Level 0").opaque_kind, Some(Kind::Group));
    // The wrapper takes its identity from the first object in document
    // order, the inner chart, but not that chart's kind.
    assert_eq!(
        named(slide, "Inner chart").opaque_kind,
        Some(Kind::AlternateContent)
    );
}

/// A retained object without a text body of its own keeps the text inside it
/// for search: a table's cells and a group's members, a line per paragraph,
/// line breaks as line feeds and fields' stored text included. Alternate
/// content gives its first choice's text, not its fallback copy's too.
/// Objects with a text body, retained or not, keep theirs in `paragraphs`.
#[test]
fn retained_objects_keep_their_inner_text_once_and_text_bodies_keep_theirs() {
    let member = |id: u32, paragraphs: &str| {
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Member {id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{XFRM}</p:spPr><p:txBody><a:bodyPr/>{paragraphs}</p:txBody></p:sp>"#
        )
    };
    let group = format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="40" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{}{}</p:grpSp>"#,
        member(
            41,
            "<a:p><a:r><a:t>North</a:t></a:r><a:br/><a:r><a:t>region</a:t></a:r></a:p>"
        ),
        member(
            42,
            r#"<a:p><a:r><a:t>Page </a:t></a:r><a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:t>7</a:t></a:fld></a:p><a:p/>"#
        ),
    );
    let alternate = format!(
        r#"<mc:AlternateContent xmlns:mc="{MC}"><mc:Choice Requires="p14">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
        member(51, "<a:p><a:r><a:t>Chosen</a:t></a:r></a:p>"),
        member(52, "<a:p><a:r><a:t>Fallback copy</a:t></a:r></a:p>"),
    );
    let outline = format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="60" name="Outline"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{XFRM}<a:custGeom/></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>Traced</a:t></a:r></a:p></p:txBody></p:sp>"#
    );
    let document = slide2_with(&format!("{group}{alternate}{outline}"));
    let slide = &document.descriptor().slides[1];
    for (name, retained) in [
        ("Table 2", "Metric\nValue\nRevenue\n120"),
        ("Group", "North\nregion\nPage 7\n"),
        ("Member 51", "Chosen"),
        ("Outline", ""),
        ("Title 1", ""),
    ] {
        assert_eq!(named(slide, name).retained_text, retained, "{name}");
    }
    let outline = named(slide, "Outline");
    assert_eq!(outline.kind, "retained_opaque");
    assert_eq!(outline.text(), "Traced");
    assert!(named(slide, "Group")
        .warnings
        .iter()
        .all(|warning| !warning.contains("searchable")));
}

/// Edit receipts, which pptx_edit hands the model, leave out the search-only
/// `retained_text` and the cell model (`table`) of the touched slide's table.
#[test]
fn edit_receipts_leave_out_retained_text_and_table_cells() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let slide = &document.descriptor().slides[1];
    assert_eq!(
        named(slide, "Table 2").retained_text,
        "Metric\nValue\nRevenue\n120"
    );
    let (written, receipt) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: named(slide, "Title 1").anchor.clone(),
                text: "Edited title".into(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        named(&written.descriptor().slides[1], "Table 2").retained_text,
        "Metric\nValue\nRevenue\n120"
    );
    assert!(named(&written.descriptor().slides[1], "Table 2")
        .table
        .is_some());
    let snapshots: Vec<&Slide> = receipt.before.iter().chain(&receipt.after).collect();
    assert_eq!(snapshots.len(), 2);
    for shape in snapshots.iter().flat_map(|slide| &slide.shapes) {
        assert_eq!(shape.retained_text, "", "{}", shape.name);
        assert!(shape.table.is_none(), "{}", shape.name);
    }
}
