//! `set_geometry` on flipped objects and groups, and which objects it can
//! move (`geometry_editable`).
use super::inherit_tests::{
    after, emu_box, export, master_title_box, part_xml, report, set_geometry, shape, MASTER,
    REPORT, SLIDE, SLIDE2,
};
use super::*;

/// Slide 1's rounded rectangle, mirrored both ways; `flipV` uses the other
/// `xsd:boolean` spelling.
fn flip_rounded_rectangle(source: &str) -> String {
    after(
        source,
        r#"name="Rounded Rectangle 3""#,
        "<a:xfrm>",
        r#"<a:xfrm flipH="1" flipV="true">"#,
    )
}

#[test]
fn a_flipped_object_moves_and_keeps_its_flips() {
    let document = report(&[(SLIDE, &flip_rounded_rectangle)]);
    export("report-flipped.pptx", &document);
    let rounded = shape(&document, 0, "Rounded Rectangle 3").clone();
    assert!(rounded.flip_h && rounded.flip_v);
    assert!(rounded.geometry_editable, "{:?}", rounded.warnings);
    // The request carries no flips, and the wire rect cannot take any.
    let moved = emu_box(4572000, 3200400, 2743200, 914400);
    let edit = set_geometry(&document, &rounded.anchor, moved);
    let (written, receipt) = document.apply(&edit).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(part_xml(&written, SLIDE).contains(
        r#"<a:xfrm flipH="1" flipV="true" rot="0"><a:off x="4572000" y="3200400"/><a:ext cx="2743200" cy="914400"/></a:xfrm>"#
    ));
    let reopened = written.shape(&rounded.anchor).unwrap();
    assert_eq!(reopened.rect, Some(moved));
    assert!(reopened.flip_h && reopened.flip_v);
    verify_slides_transaction(
        document.source_bytes().to_vec(),
        &edit,
        written.source_bytes(),
    )
    .unwrap();
    export("report-flipped-moved.pptx", &written);
    let wire = serde_json::json!({
        "op": "set_geometry",
        "anchor": rounded.anchor,
        "rect": {"x": 1.0, "y": 1.0, "width": 1.0, "height": 1.0, "rotation": 0.0, "flip_h": true},
    });
    assert!(serde_json::from_value::<SlidesOperation>(wire).is_err());
    // `0` and `false` are not flips.
    let unflipped = |source: &str| {
        after(
            source,
            r#"name="Rounded Rectangle 3""#,
            "<a:xfrm>",
            r#"<a:xfrm flipH="0" flipV="false">"#,
        )
    };
    let rounded = shape(&report(&[(SLIDE, &unflipped)]), 0, "Rounded Rectangle 3").clone();
    assert!(!rounded.flip_h && !rounded.flip_v);
}

#[test]
fn an_inherited_flipped_box_becomes_the_object_own_with_its_flips() {
    let flipped = |source: &str| {
        after(
            source,
            r#"<p:ph type="title"/>"#,
            "<a:xfrm>",
            r#"<a:xfrm flipH="1">"#,
        )
    };
    let document = report(&[(MASTER, &flipped)]);
    let title = shape(&document, 1, "Title 1").clone();
    assert_eq!(title.geometry_source, Some(SlideGeometrySource::Master));
    assert!(title.flip_h && !title.flip_v);
    assert!(title.geometry_editable);
    let moved = SlideRect {
        x: 54.0,
        ..master_title_box()
    };
    let (written, receipt) = document
        .apply(&set_geometry(&document, &title.anchor, moved))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(part_xml(&written, SLIDE2).contains(
        r#"<p:spPr><a:xfrm flipH="1"><a:off x="685800" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm></p:spPr>"#
    ));
    let reopened = written.shape(&title.anchor).unwrap();
    assert_eq!(
        reopened.geometry_source,
        Some(SlideGeometrySource::Explicit)
    );
    assert_eq!(reopened.rect, Some(moved));
    assert!(reopened.flip_h && !reopened.flip_v);
    export("report-flipped-title-moved.pptx", &written);
    // A rotation goes beside the flip.
    let turned = SlideRect {
        rotation: 15.0,
        ..moved
    };
    let (written, receipt) = document
        .apply(&set_geometry(&document, &title.anchor, turned))
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(part_xml(&written, SLIDE2)
        .contains(r#"<p:spPr><a:xfrm rot="900000" flipH="1"><a:off x="685800" y="274638"/>"#));
}

/// A group on slide 1 at `(1 in, 3.5 in)`, 2 in × 0.5 in, whose members sit
/// side by side in a child space equal to its box, as PowerPoint writes a
/// group it has not scaled. `properties` is the group's `grpSpPr`.
fn with_group(properties: &str) -> impl Fn(&str) -> String + '_ {
    move |source: &str| {
        source.replace(
            "</p:spTree>",
            &format!(
                r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="6" name="Group 5"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>{properties}{}{}</p:grpSp></p:spTree>"#,
                member(7, "Member A", 914400),
                member(8, "Member B", 1828800),
            ),
        )
    }
}

fn member(id: u32, name: &str, x: i64) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x}" y="3200400"/><a:ext cx="914400" cy="457200"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="1E5A96"/></a:solidFill></p:spPr></p:sp>"#
    )
}

const GROUP_PROPERTIES: &str = r#"<p:grpSpPr><a:xfrm><a:off x="914400" y="3200400"/><a:ext cx="1828800" cy="457200"/><a:chOff x="914400" y="3200400"/><a:chExt cx="1828800" cy="457200"/></a:xfrm></p:grpSpPr>"#;

/// Each member's box on the slide in EMU, `[x, y, cx, cy]`, computed from
/// the XML as DrawingML defines it: the group maps its child space
/// (`chOff`, `chExt`) onto its own box (`off`, `ext`). Independent of the
/// engine, whose members (`SlideShape::members`) must agree.
fn member_boxes(document: &SlidesDocument) -> Vec<[i64; 4]> {
    let root = xml::parse(&part_xml(document, SLIDE)).unwrap();
    let group = root.first("grpSp").unwrap();
    let transform = group.child("grpSpPr").unwrap().child("xfrm").unwrap();
    let pair = |name: &str, x: &str, y: &str| {
        let node = transform.child(name).unwrap();
        let value = |key| node.attr(key).unwrap().parse::<i64>().unwrap();
        (value(x), value(y))
    };
    let (off, ext) = (pair("off", "x", "y"), pair("ext", "cx", "cy"));
    let (child_off, child_ext) = (pair("chOff", "x", "y"), pair("chExt", "cx", "cy"));
    group
        .children
        .iter()
        .filter(|node| node.name == "sp")
        .map(|member| {
            let xfrm = member.first("xfrm").unwrap();
            let value = |name: &str, key| {
                xfrm.child(name)
                    .unwrap()
                    .attr(key)
                    .unwrap()
                    .parse::<i64>()
                    .unwrap()
            };
            [
                off.0 + (value("off", "x") - child_off.0) * ext.0 / child_ext.0,
                off.1 + (value("off", "y") - child_off.1) * ext.1 / child_ext.1,
                value("ext", "cx") * ext.0 / child_ext.0,
                value("ext", "cy") * ext.1 / child_ext.1,
            ]
        })
        .collect()
}

/// The boxes the engine placed a group's members at, in EMU.
fn engine_member_boxes(group: &SlideShape) -> Vec<[i64; 4]> {
    let emu = |points: f64| (points * 12700.0).round() as i64;
    group
        .members
        .iter()
        .map(|member| {
            let rect = member.rect.unwrap();
            [emu(rect.x), emu(rect.y), emu(rect.width), emu(rect.height)]
        })
        .collect()
}

#[test]
fn moving_a_group_moves_and_scales_its_members() {
    let document = report(&[(SLIDE, &with_group(GROUP_PROPERTIES))]);
    export("report-group.pptx", &document);
    let group = shape(&document, 0, "Group 5").clone();
    assert_eq!((group.kind.as_str(), group.opaque_kind), ("group", None));
    assert_eq!(group.rect, Some(emu_box(914400, 3200400, 1828800, 457200)));
    assert_eq!(engine_member_boxes(&group), member_boxes(&document));
    assert!(group.geometry_editable, "{:?}", group.warnings);
    assert_eq!(
        member_boxes(&document),
        [
            [914400, 3200400, 914400, 457200],
            [1828800, 3200400, 914400, 457200]
        ]
    );
    // Moved to (3 in, 4 in) at twice the size.
    let moved = emu_box(2743200, 3657600, 3657600, 914400);
    let edit = set_geometry(&document, &group.anchor, moved);
    let (written, receipt) = document.apply(&edit).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let moved_group = written.shape(&group.anchor).unwrap();
    assert_eq!(moved_group.rect, Some(moved));
    assert_eq!(engine_member_boxes(moved_group), member_boxes(&written));
    assert_eq!(
        member_boxes(&written),
        [
            [2743200, 3657600, 1828800, 914400],
            [4572000, 3657600, 1828800, 914400]
        ]
    );
    // Only the group's offset, extent and rotation change: its child space
    // and every member stay byte for byte.
    let xml = part_xml(&written, SLIDE);
    assert!(xml.contains(r#"<p:grpSpPr><a:xfrm rot="0"><a:off x="2743200" y="3657600"/><a:ext cx="3657600" cy="914400"/><a:chOff x="914400" y="3200400"/><a:chExt cx="1828800" cy="457200"/></a:xfrm></p:grpSpPr>"#));
    let members = |xml: &str| {
        let start = xml.find("</p:grpSpPr>").unwrap();
        xml[start..xml.find("</p:grpSp>").unwrap()].to_owned()
    };
    assert_eq!(members(&xml), members(&part_xml(&document, SLIDE)));
    verify_slides_transaction(
        document.source_bytes().to_vec(),
        &edit,
        written.source_bytes(),
    )
    .unwrap();
    export("report-group-moved.pptx", &written);
}

#[test]
fn a_group_without_a_transform_of_its_own_never_takes_a_member_box() {
    let document = report(&[(SLIDE, &with_group("<p:grpSpPr/>"))]);
    let group = shape(&document, 0, "Group 5").clone();
    assert_eq!((group.rect, group.geometry_source), (None, None));
    assert!(!group.geometry_editable);
    let error = document
        .apply(&set_geometry(
            &document,
            &group.anchor,
            emu_box(0, 0, 914400, 914400),
        ))
        .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::RefusedEdit);
    assert!(
        error.message.contains("no transform of its own"),
        "{error:?}"
    );
}

#[test]
fn alternate_content_and_a_placeholder_without_shape_properties_cannot_be_moved() {
    const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
    const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";
    let choice = |name: &str| {
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="9" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="914400" y="3200400"/><a:ext cx="914400" cy="457200"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:sp>"#
        )
    };
    // The body placeholder again, with no `spPr` to hold a box of its own.
    let bare = r#"<p:sp><p:nvSpPr><p:cNvPr id="10" name="Bare body"/><p:cNvSpPr/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Bare</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let objects = |source: &str| {
        source.replace(
            "</p:spTree>",
            &format!(
                r#"<mc:AlternateContent xmlns:mc="{MC}"><mc:Choice xmlns:p14="{P14}" Requires="p14">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>{bare}</p:spTree>"#,
                choice("Choice"),
                choice("Fallback"),
            ),
        )
    };
    let document = report(&[(SLIDE, &objects)]);
    for (name, reason) in [
        ("Choice", "Alternate content keeps a box for each choice"),
        ("Bare body", "no shape properties to hold a transform"),
    ] {
        let object = shape(&document, 0, name).clone();
        assert!(object.rect.is_some(), "{name}");
        assert!(!object.geometry_editable, "{name}");
        assert!(
            object
                .warnings
                .iter()
                .any(|warning| warning.contains(reason)),
            "{name}: {:?}",
            object.warnings
        );
        let error = document
            .apply(&set_geometry(
                &document,
                &object.anchor,
                emu_box(0, 0, 914400, 914400),
            ))
            .unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::RefusedEdit, "{name}");
        assert!(error.message.contains(reason), "{name}: {error:?}");
    }
}

#[test]
fn moving_the_inherited_report_title_patches_only_its_slide() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    // Every object report.pptx gives a box can be moved.
    for object in document.descriptor.slides.iter().flat_map(|s| &s.shapes) {
        assert_eq!(
            object.geometry_editable,
            object.rect.is_some(),
            "{object:?}"
        );
    }
    let title = shape(&document, 1, "Title 1").clone();
    let moved = SlideRect {
        x: 54.0,
        ..master_title_box()
    };
    let (written, receipt) = document
        .apply(&set_geometry(&document, &title.anchor, moved))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE2]);
    assert!(receipt.preservation.parts_added.is_empty());
    assert!(receipt.preservation.parts_removed.is_empty());
    let reopened = SlidesDocument::open(written.source_bytes().to_vec()).unwrap();
    let title = reopened.shape(&title.anchor).unwrap();
    assert_eq!(title.rect, Some(moved));
    assert_eq!(title.geometry_source, Some(SlideGeometrySource::Explicit));
}
