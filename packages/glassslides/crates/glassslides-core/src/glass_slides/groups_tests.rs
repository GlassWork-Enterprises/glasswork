//! Groups: members read, placed through the group's transform, drawn and
//! kept read-only.
use super::inherit_tests::{
    after, emu_box, export, report, set_geometry, shape, MASTER, SLIDE, SLIDE2,
};
use super::tests::{deck_with_slides, slide_xml};
use super::*;

/// A quarter inch, 18 pt, in EMU.
const E: i64 = 228_600;

/// A filled preset shape member at `[x, y, cx, cy]` EMU, turned `degrees`.
fn member(id: u32, name: &str, [x, y, cx, cy]: [i64; 4], degrees: i64, preset: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm rot="{}"><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="{preset}"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="1E5A96"/></a:solidFill></p:spPr></p:sp>"#,
        degrees * 60_000
    )
}

/// A group whose `xfrm` carries `attributes`, its box `[x, y, cx, cy]` and
/// child space `[x, y, cx, cy]` in EMU, around `members`.
fn group(
    id: u32,
    name: &str,
    attributes: &str,
    [x, y, cx, cy]: [i64; 4],
    [child_x, child_y, child_cx, child_cy]: [i64; 4],
    members: &str,
) -> String {
    format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm{attributes}><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/><a:chOff x="{child_x}" y="{child_y}"/><a:chExt cx="{child_cx}" cy="{child_cy}"/></a:xfrm></p:grpSpPr>{members}</p:grpSp>"#
    )
}

/// `objects` on top of the part's shape tree.
fn with(objects: String) -> impl Fn(&str) -> String {
    move |source: &str| source.replacen("</p:spTree>", &format!("{objects}</p:spTree>"), 1)
}

/// A group of five kinds of member, drawn at twice their child size: a
/// rectangle, an ellipse, a text box, report.pptx's picture and a chart
/// the preview retains.
fn grouped_shapes() -> String {
    let text = r#"<p:sp><p:nvSpPr><p:cNvPr id="13" name="Grouped label" descr="label"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="228600"/><a:ext cx="914400" cy="228600"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr sz="1200"/><a:t>North region</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let picture = r#"<p:pic><p:nvPicPr><p:cNvPr id="14" name="Grouped logo"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId3"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="685800" y="0"/><a:ext cx="228600" cy="228600"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#;
    let chart = r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="15" name="Grouped chart"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="457200" y="228600"/><a:ext cx="457200" cy="228600"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></p:graphicFrame>"#;
    group(
        10,
        "Grouped shapes",
        "",
        [4 * E, 12 * E, 8 * E, 4 * E],
        [0, 0, 4 * E, 2 * E],
        &format!(
            "{}{}{text}{picture}{chart}",
            member(11, "Grouped bar", [0, 0, 2 * E, E], 0, "rect"),
            member(12, "Grouped dot", [2 * E, 0, E, E], 0, "ellipse"),
        ),
    )
}

pub(super) fn grouped_report() -> SlidesDocument {
    report(&[(SLIDE, &with(grouped_shapes()))])
}

fn named<'a>(shapes: &'a [SlideShape], name: &str) -> &'a SlideShape {
    shapes.iter().find(|shape| shape.name == name).unwrap()
}

/// `rect` rounded to thousandths of a point, as `[x, y, width, height,
/// rotation]`.
fn rounded(rect: Option<SlideRect>) -> [f64; 5] {
    let rect = rect.unwrap();
    [rect.x, rect.y, rect.width, rect.height, rect.rotation]
        .map(|value| (value * 1000.0).round() / 1000.0 + 0.0)
}

#[test]
fn a_grouped_shapes_fixture_renders_its_children() {
    let document = grouped_report();
    export("groups-report.pptx", &document);
    let group = shape(&document, 0, "Grouped shapes");
    assert_eq!((group.kind.as_str(), group.opaque_kind), ("group", None));
    assert!(group.geometry_editable && !group.editable_text);
    let kinds: Vec<_> = group
        .members
        .iter()
        .map(|member| (member.name.as_str(), member.kind.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Grouped bar", "shape"),
            ("Grouped dot", "shape"),
            ("Grouped label", "text"),
            ("Grouped logo", "image"),
            ("Grouped chart", "retained_opaque"),
        ]
    );
    // Child space is half the group's box: every member doubles.
    assert_eq!(
        rounded(named(&group.members, "Grouped bar").rect),
        [72.0, 216.0, 72.0, 36.0, 0.0]
    );
    assert_eq!(
        rounded(named(&group.members, "Grouped logo").rect),
        [180.0, 216.0, 36.0, 36.0, 0.0]
    );
    // The group carries the retained chart's warning, once, naming it.
    const CHART: &str = "Member 'Grouped chart': Chart is retained without a preview; its content cannot be edited here";
    assert_eq!(
        group
            .warnings
            .iter()
            .filter(|warning| warning.contains("Chart is retained"))
            .collect::<Vec<_>>(),
        [CHART],
        "{:?}",
        group.warnings
    );
    // The group's own text is its members' text, for search.
    assert_eq!(group.retained_text, "North region");
    let render = document.render(0).unwrap();
    let svg = &render.svg;
    assert!(svg.contains(r#"<g id="shape-4-group">"#), "{svg}");
    assert!(svg.contains(r##"<g transform="translate(72 216) rotate(0 36 18)"><rect width="72" height="36" rx="0" fill="#1E5A96"/>"##));
    assert!(svg.contains(r##"<g transform="translate(144 216) rotate(0 18 18)"><ellipse cx="18" cy="18" rx="18" ry="18" fill="#1E5A96"/>"##));
    assert!(svg.contains(r#"<g id="shape-4-member-text-2">"#));
    assert!(svg.contains(">North region</tspan>"));
    assert_eq!(
        svg.matches("<image ").count(),
        2,
        "the slide's and the group's"
    );
    assert!(svg.contains("Grouped chart (Chart, retained)"));
    assert!(render.warnings.iter().any(|warning| warning == CHART));
    // Members report no fit: only the slide's own text objects do.
    assert!(render
        .text_fit
        .iter()
        .all(|fit| !["11", "12", "13", "14", "15"].contains(&fit.shape_id.as_str())));
    let png = document.render_png(0, 960).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    // Image previews travel in renders only, members' included.
    let json = serde_json::to_string(document.descriptor()).unwrap();
    assert!(!json.contains("data:image"));
    assert!(
        document.preview_bytes()
            > SlidesDocument::open(super::inherit_tests::REPORT.to_vec())
                .unwrap()
                .preview_bytes()
    );
}

/// The groups `libreoffice_group_probe.py` checked: a group scaled twice as
/// wide as tall with members turned 90° and 30°, a group turned 30°, a
/// group mirrored left to right and one top to bottom, each with a member
/// turned 20°, and a group at half size holding a group at twice size.
fn transformed_groups() -> String {
    let scaled = group(
        20,
        "Scaled",
        "",
        [2 * E, 2 * E, 8 * E, 2 * E],
        [0, 0, 4 * E, 2 * E],
        &[
            member(21, "S plain", [0, 0, E, E / 2], 0, "rect"),
            member(22, "S quarter", [2 * E, 0, E, E / 2], 90, "rect"),
            member(23, "S thirty", [3 * E, E, E, E / 2], 30, "rect"),
        ]
        .concat(),
    );
    let rotated = group(
        30,
        "Rotated",
        r#" rot="1800000""#,
        [16 * E, 2 * E, 8 * E, 4 * E],
        [E, E, 8 * E, 4 * E],
        &[
            member(31, "R a", [E, E, 2 * E, E], 0, "rect"),
            member(32, "R b", [6 * E, 3 * E, 2 * E, E], 20, "rect"),
        ]
        .concat(),
    );
    let mirrored = |id: u32, name: &str, flip: &str, [x, y]: [i64; 2]| {
        group(
            id,
            name,
            flip,
            [x, y, 8 * E, 4 * E],
            [0, 0, 8 * E, 4 * E],
            &[
                member(id + 1, &format!("{name} a"), [0, 0, 2 * E, E], 0, "rect"),
                member(
                    id + 2,
                    &format!("{name} b"),
                    [5 * E, 2 * E, 2 * E, E],
                    20,
                    "rect",
                ),
            ]
            .concat(),
        )
    };
    let nested = group(
        50,
        "Outer",
        "",
        [28 * E, 8 * E, 4 * E, 4 * E],
        [0, 0, 8 * E, 8 * E],
        &format!(
            "{}{}",
            member(51, "N a", [0, 0, 2 * E, 2 * E], 0, "rect"),
            group(
                52,
                "Inner",
                "",
                [4 * E, 4 * E, 4 * E, 2 * E],
                [10 * E, 10 * E, 2 * E, E],
                &[
                    member(53, "N b", [10 * E, 10 * E, E, E], 0, "rect"),
                    member(54, "N c", [11 * E, 10 * E, E, E / 2], 90, "rect"),
                ]
                .concat(),
            )
        ),
    );
    [
        scaled,
        rotated,
        mirrored(40, "Flipped", r#" flipH="1""#, [2 * E, 8 * E]),
        mirrored(45, "Upended", r#" flipV="true""#, [16 * E, 10 * E]),
        nested,
    ]
    .concat()
}

#[test]
fn members_follow_the_group_scale_quarter_turns_mirrors_rotation_and_nesting() {
    let document = report(&[(SLIDE, &with(transformed_groups()))]);
    export("groups-transforms.pptx", &document);
    let slide = &document.descriptor().slides[0];
    let placed = |group: &str, member: &str| {
        let member = named(&named(&slide.shapes, group).members, member);
        (rounded(member.rect), member.flip_h, member.flip_v)
    };
    // Twice as wide: a member turned 90° takes the scales swapped, so its
    // box stays square on the slide; one turned 30° does not. Centres
    // follow the child space. LibreOffice 26.8 places all three alike.
    assert_eq!(placed("Scaled", "S plain").0, [36.0, 36.0, 36.0, 9.0, 0.0]);
    assert_eq!(
        placed("Scaled", "S quarter").0,
        [117.0, 31.5, 18.0, 18.0, 90.0]
    );
    assert_eq!(
        placed("Scaled", "S thirty").0,
        [144.0, 54.0, 36.0, 9.0, 30.0]
    );
    // Turned 30° about the group's centre, (360, 72) pt, and 30° more.
    assert_eq!(
        placed("Rotated", "R a").0,
        [308.735, 12.617, 36.0, 18.0, 30.0]
    );
    assert_eq!(
        placed("Rotated", "R b").0,
        [368.677, 88.794, 36.0, 18.0, 50.0]
    );
    // Mirrored about the centre: members swap sides, take the group's flip,
    // and a turned member turns the other way, as LibreOffice turns it.
    assert_eq!(
        placed("Flipped", "Flipped a"),
        ([144.0, 144.0, 36.0, 18.0, 0.0], true, false)
    );
    assert_eq!(
        placed("Flipped", "Flipped b"),
        ([54.0, 180.0, 36.0, 18.0, 340.0], true, false)
    );
    assert_eq!(
        placed("Upended", "Upended a"),
        ([288.0, 234.0, 36.0, 18.0, 0.0], false, true)
    );
    assert_eq!(
        placed("Upended", "Upended b"),
        ([378.0, 198.0, 36.0, 18.0, 340.0], false, true)
    );
    // Half size around twice size: the inner group's members come out at
    // their own child size, placed through both.
    let outer = named(&slide.shapes, "Outer");
    assert_eq!(
        rounded(named(&outer.members, "N a").rect),
        [504.0, 144.0, 18.0, 18.0, 0.0]
    );
    let inner = named(&outer.members, "Inner");
    assert_eq!(inner.kind, "group");
    assert_eq!(rounded(inner.rect), [540.0, 180.0, 36.0, 18.0, 0.0]);
    assert_eq!(
        rounded(named(&inner.members, "N b").rect),
        [540.0, 180.0, 18.0, 18.0, 0.0]
    );
    assert_eq!(
        rounded(named(&inner.members, "N c").rect),
        [558.0, 180.0, 18.0, 9.0, 90.0]
    );
    // An anchor on a nested member refuses and names the slide object that
    // holds it, the outermost group.
    let nested = named(&inner.members, "N b").anchor.clone();
    assert_eq!(
        document.resolve_anchor(&nested).unwrap_err().message,
        "The anchor names a member of the group 'Outer', which is read-only; anchor the group instead"
    );
    // Each member is drawn at its placed box.
    let svg = document.render(0).unwrap().svg;
    assert!(
        svg.contains(r#"<g transform="translate(117 31.5) rotate(90 9 9)">"#),
        "{svg}"
    );
    assert!(svg.contains(r#"<g id="shape-8-member-1-group">"#), "{svg}");
    assert!(svg.contains(r#"<g transform="translate(558 180) rotate(90 9 4.5)">"#));
}

/// Members turned either side of each quarter-turn boundary, in a group
/// twice as wide as its child space.
const QUARTER_BOUNDARIES: [i64; 8] = [44, 45, 134, 135, 224, 225, 314, 315];

fn quarter_turns() -> String {
    let members: String = QUARTER_BOUNDARIES
        .iter()
        .zip(0i64..)
        .map(|(degrees, index)| {
            member(
                101 + index as u32,
                &format!("Q{degrees}"),
                [2 * index * E, 0, E, E / 2],
                *degrees,
                "rect",
            )
        })
        .collect();
    group(
        100,
        "Quarters",
        "",
        [E, 16 * E, 32 * E, 2 * E],
        [0, 0, 16 * E, 2 * E],
        &members,
    )
}

#[test]
fn a_member_turned_from_45_up_to_135_degrees_takes_the_scales_swapped() {
    // Half-way angles round up, as LibreOffice 26.8 swaps them: 45° and
    // 225° swap, 135° and 315° do not.
    let document = report(&[(SLIDE, &with(quarter_turns()))]);
    let group = shape(&document, 0, "Quarters");
    let sizes: Vec<_> = group
        .members
        .iter()
        .map(|member| {
            let rect = rounded(member.rect);
            (member.name.as_str(), rect[2], rect[3])
        })
        .collect();
    assert_eq!(
        sizes,
        [
            ("Q44", 36.0, 9.0),
            ("Q45", 18.0, 18.0),
            ("Q134", 18.0, 18.0),
            ("Q135", 36.0, 9.0),
            ("Q224", 36.0, 9.0),
            ("Q225", 18.0, 18.0),
            ("Q314", 18.0, 18.0),
            ("Q315", 36.0, 9.0),
        ]
    );
}

#[test]
fn a_group_of_level_lines_maps_its_flat_child_space_one_to_one() {
    // A child space of zero height (members on one line) cannot be divided
    // by; the group maps it one to one.
    let level = group(
        60,
        "Level",
        "",
        [2 * E, 2 * E, 4 * E, 0],
        [0, 0, 2 * E, 0],
        &member(61, "Rule", [E, 0, E, 0], 0, "rect"),
    );
    let document = report(&[(SLIDE, &with(level))]);
    let group = shape(&document, 0, "Level");
    assert_eq!(group.kind, "group");
    assert_eq!(rounded(group.members[0].rect), [72.0, 36.0, 36.0, 0.0, 0.0]);
}

#[test]
fn group_members_are_read_only_and_reached_only_through_the_group() {
    let title = r#"<p:sp><p:nvSpPr><p:cNvPr id="16" name="Grouped title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>Placed by the layout</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let objects = grouped_shapes().replace("</p:grpSp>", &format!("{title}</p:grpSp>"));
    let document = report(&[(SLIDE, &with(objects))]);
    let group = shape(&document, 0, "Grouped shapes").clone();
    let label = named(&group.members, "Grouped label");
    assert_eq!(label.kind, "text");
    assert!(!label.editable_text && !label.geometry_editable);
    assert!(group.members.iter().all(|member| !member.geometry_editable));
    // A placeholder member keeps no layout box: that box is a place on the
    // slide, not in the group's child space.
    let placeholder = named(&group.members, "Grouped title");
    assert_eq!(
        (placeholder.rect, placeholder.geometry_source),
        (None, None)
    );
    // The group's copy of a member's warning names the member.
    assert!(group.warnings.contains(
        &"Member 'Grouped title': Object has no resolved geometry; open the original application for its placement".to_owned()
    ));
    // Anchors reach the group, never a member.
    let refusal = document.resolve_anchor(&label.anchor).unwrap_err();
    assert_eq!(refusal.kind, SlidesErrorKind::StaleAnchor);
    assert_eq!(
        refusal.message,
        "The anchor names a member of the group 'Grouped shapes', which is read-only; anchor the group instead"
    );
    let edit = SlidesTransaction {
        base_revision: document.revision().clone(),
        edits: vec![SlidesOperation::SetText {
            anchor: label.anchor.clone(),
            text: "South".into(),
        }],
        actor: None,
    };
    let error = document.apply(&edit).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    assert!(error.message.contains("member of the group"), "{error:?}");
    // Search finds a member's text on the group, read-only.
    let hits = document.search("north", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].anchor, group.anchor);
    assert_eq!(
        (hits[0].source, hits[0].editable),
        (SlidesSearchSource::RetainedText, false)
    );
    // Moving the group moves its drawn members; receipts leave them out.
    let moved = emu_box(0, 0, 16 * E, 8 * E);
    let (written, receipt) = document
        .apply(&set_geometry(&document, &group.anchor, moved))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let bar = named(
        &written.shape(&group.anchor).unwrap().members,
        "Grouped bar",
    );
    assert_eq!(rounded(bar.rect), [0.0, 0.0, 144.0, 72.0, 0.0]);
    for snapshot in receipt.before.iter().chain(&receipt.after) {
        assert!(snapshot.shapes.iter().all(|shape| shape.members.is_empty()));
    }
}

#[test]
fn only_an_object_with_its_own_text_warns_that_fields_stop_whole_shape_edits() {
    const WHOLE_SHAPE: &str =
        "Text with fields or hyperlinks is retained; whole-shape text edits are unavailable";
    let field = r#"<a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:rPr lang="en-US"/><a:t>7</a:t></a:fld>"#;
    let folio = |id: u32, name: &str| {
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="228600"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US"/><a:t>Page </a:t></a:r>{field}</a:p></p:txBody></p:sp>"#
        )
    };
    let objects = format!(
        "{}{}",
        folio(70, "Folio"),
        group(
            71,
            "Folio group",
            "",
            [0, 4 * E, 4 * E, E],
            [0, 0, 4 * E, E],
            &folio(72, "Grouped folio"),
        )
    );
    // A field in a table cell refuses that cell's edit; the table's own
    // warnings do not speak of whole-shape edits.
    let cell_field = |source: &str| after(source, "<a:tbl>", "</a:r>", &format!("</a:r>{field}"));
    let document = report(&[(SLIDE, &with(objects)), (SLIDE2, &cell_field)]);
    let warns = |slide: usize, name: &str| {
        shape(&document, slide, name)
            .warnings
            .iter()
            .any(|warning| warning == WHOLE_SHAPE)
    };
    assert!(warns(0, "Folio"));
    assert!(!warns(0, "Folio group"));
    let table = shape(&document, 1, "Table 2");
    assert_eq!(table.kind, "table");
    assert!(table
        .table
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .any(|cell| !cell.editable_text));
    assert!(!warns(1, "Table 2"));
}

#[test]
fn a_group_names_the_member_each_carried_warning_is_about() {
    // A member group the reader cannot place and has no box for: one
    // warning of its own quotes its name, the others do not.
    let inner = format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="76" name="Inner"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{}</p:grpSp>"#,
        member(77, "Kept", [0, 0, E, E], 0, "rect")
    );
    let holder = group(75, "Holder", "", [0, 0, 2 * E, E], [0, 0, 2 * E, E], &inner);
    let document = report(&[(SLIDE, &with(holder))]);
    let holder = shape(&document, 0, "Holder");
    assert_eq!(holder.members[0].kind, "retained_opaque");
    assert_eq!(
        holder.warnings,
        [
            "'Inner' is not previewed as a group: it has no transform of its own",
            "Member 'Inner': Group is retained without a preview; its members cannot be edited here",
            "Member 'Inner': Object has no resolved geometry; open the original application for its placement",
        ]
    );
}

#[test]
fn a_group_the_reader_cannot_place_stays_retained_and_says_why() {
    let xfrm = |children: &str| format!("<p:grpSpPr><a:xfrm>{children}</a:xfrm></p:grpSpPr>");
    let box_ = r#"<a:off x="457200" y="457200"/><a:ext cx="914400" cy="914400"/>"#;
    let good = member(71, "Kept", [0, 0, E, E], 0, "rect");
    let cases = [
        (
            "<p:grpSpPr/>".to_owned(),
            good.clone(),
            "it has no transform of its own",
        ),
        (
            xfrm(box_),
            good.clone(),
            "its transform has no child space (chOff)",
        ),
        (
            xfrm(&format!(r#"{box_}<a:chOff x="0" y="0"/>"#)),
            good.clone(),
            "its transform has no child space (chExt)",
        ),
        (
            xfrm(&format!(
                r#"{box_}<a:chOff x="left" y="0"/><a:chExt cx="1" cy="1"/>"#
            )),
            good.clone(),
            "its transform's chOff is unreadable",
        ),
        (
            xfrm(&format!(
                r#"{box_}<a:chOff x="0" y="0"/><a:chExt cx="-1" cy="1"/>"#
            )),
            good.clone(),
            "its child space has a negative extent",
        ),
        (
            xfrm(&format!(
                r#"{box_}<a:chOff x="0" y="0"/><a:chExt cx="914400" cy="914400"/>"#
            )),
            format!("{good}<p:sp><p:spPr/></p:sp>"),
            "a member could not be read (Slide object has no stable identity)",
        ),
        (
            xfrm(&format!(
                r#"{box_}<a:chOff x="0" y="0"/><a:chExt cx="914400" cy="914400"/>"#
            )),
            member(72, "Inside out", [0, 0, -E, E], 0, "rect"),
            "a member could not be read (Invalid negative object extent)",
        ),
    ];
    for (properties, members, reason) in cases {
        let broken = format!(
            r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="70" name="Broken"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>{properties}{members}</p:grpSp>"#
        );
        let document = report(&[(SLIDE, &with(broken))]);
        let group = shape(&document, 0, "Broken");
        assert_eq!(
            (group.kind.as_str(), group.opaque_kind),
            ("retained_opaque", Some(SlidesOpaqueKind::Group)),
            "{reason}"
        );
        assert!(group.members.is_empty());
        assert!(
            group
                .warnings
                .contains(&format!("'Broken' is not previewed as a group: {reason}")),
            "{reason}: {:?}",
            group.warnings
        );
        if group.rect.is_some() {
            assert!(document
                .render(0)
                .unwrap()
                .svg
                .contains("Broken (Group, retained)"));
        }
    }
}

/// A slide holding one group of `count` bare members, then `tail`.
fn slide_with_group(id: usize, count: usize, tail: &str) -> String {
    let members: String = (0..count)
        .map(|index| {
            format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{}" name=""/></p:nvSpPr></p:sp>"#,
                index + 2
            )
        })
        .collect();
    slide_xml(&format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="1" name="Group {id}"/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="100" cy="100"/><a:chOff x="0" y="0"/><a:chExt cx="100" cy="100"/></a:xfrm></p:grpSpPr>{members}{tail}</p:grpSp>"#
    ))
}

#[test]
fn group_members_share_the_deck_budget_and_a_refused_group_spends_none() {
    // 60,000 members fit; the next group fails on its last member, having
    // read 30,000, and gives them back, so 40,000 more still fit, and
    // nothing is left for one more.
    let bytes = deck_with_slides(&[
        slide_with_group(1, 60_000, ""),
        slide_with_group(2, 30_000, "<p:sp><p:spPr/></p:sp>"),
        slide_with_group(3, 40_000, ""),
        slide_with_group(4, 1, ""),
    ]);
    let document = SlidesDocument::open(bytes).unwrap();
    let groups: Vec<_> = document
        .descriptor()
        .slides
        .iter()
        .map(|slide| {
            let group = &slide.shapes[0];
            (group.kind.as_str(), group.members.len())
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("group", 60_000),
            ("retained_opaque", 0),
            ("group", 40_000),
            ("retained_opaque", 0)
        ]
    );
    let last = &document.descriptor().slides[3].shapes[0];
    assert!(last.warnings.contains(&format!(
        "'Group 4' is not previewed as a group: the deck's {MAX_DECK_SHAPES}-member budget for drawing groups is spent"
    )));
    // Members' warnings reach their group once, however many members
    // (here all unnamed) share them.
    let first = &document.descriptor().slides[0].shapes[0];
    assert_eq!(
        first
            .warnings
            .iter()
            .filter(|warning| warning.contains("Object has no resolved geometry"))
            .collect::<Vec<_>>(),
        ["Member '': Object has no resolved geometry; open the original application for its placement"]
    );
}

#[test]
fn a_group_in_master_artwork_draws_its_members_but_not_retained_ones() {
    let chart = r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="83" name="Crest chart"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="228600" cy="228600"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></p:graphicFrame>"#;
    let crest = group(
        80,
        "Crest",
        "",
        [0, 0, 2 * E, E],
        [0, 0, 2 * E, E],
        &format!(
            "{}{chart}",
            member(81, "Crest bar", [0, 0, 2 * E, E], 0, "rect")
        ),
    );
    let document = report(&[(MASTER, &with(crest))]);
    let artwork = &document.descriptor().artwork[MASTER];
    assert_eq!(
        (artwork[0].name.as_str(), artwork[0].kind.as_str()),
        ("Crest", "group")
    );
    assert!(artwork[0]
        .members
        .iter()
        .all(|member| !member.geometry_editable));
    let render = document.render(0).unwrap();
    assert!(
        render.svg.contains(r#"<g id="artwork-0-group">"#),
        "{}",
        render.svg
    );
    assert!(render
        .svg
        .contains(r##"<rect width="36" height="18" rx="0" fill="#1E5A96"/>"##));
    assert!(!render.svg.contains("Crest chart"));
    assert!(render.warnings.contains(
        &"Chart 'Crest chart' in the slide master artwork is retained and not drawn".to_owned()
    ));
    assert!(document.search("crest", 10).is_empty());
}

#[test]
fn hostile_group_nesting_rotations_and_scales_stay_bounded() {
    // Groups nested as deep as the XML limit allows are read level by level.
    let depth: u32 = 110;
    let mut nested = member(1_000, "Core", [E, E, E, E], 0, "rect");
    for level in (0..depth).rev() {
        nested = group(
            level,
            &format!("Level {level}"),
            "",
            [E, E, E, E],
            [E, E, E, E],
            &nested,
        );
    }
    let document = report(&[(SLIDE, &with(nested))]);
    let mut current = shape(&document, 0, "Level 0");
    for _ in 1..depth {
        assert_eq!(current.kind, "group");
        current = &current.members[0];
    }
    assert_eq!(
        rounded(current.members[0].rect),
        [18.0, 18.0, 18.0, 18.0, 0.0]
    );
    document.render(0).unwrap();

    // A rotation that is not a number reads as none.
    let turned = group(
        90,
        "Unturned",
        r#" rot="NaN""#,
        [0, 0, E, E],
        [0, 0, E, E],
        &member(91, "Member", [0, 0, E, E], 0, "rect").replace(r#"rot="0""#, r#"rot="inf""#),
    );
    let document = report(&[(SLIDE, &with(turned))]);
    let group_shape = shape(&document, 0, "Unturned");
    assert_eq!(group_shape.rect.unwrap().rotation, 0.0);
    assert_eq!(
        rounded(group_shape.members[0].rect),
        [0.0, 0.0, 18.0, 18.0, 0.0]
    );
    document.render_png(0, 320).unwrap();

    // Scales that multiply past the coordinate bound refuse the group whose
    // placement crosses it, however they are nested.
    let far = group(
        92,
        "Far",
        "",
        [0, 0, 1_000_000_000, 100],
        [0, 0, 100_000_000, 100],
        &group(
            93,
            "Farther",
            "",
            [0, 0, 1_000_000_000, 100],
            [0, 0, 100_000_000, 100],
            &member(94, "Edge", [90_000_000, 0, 1, 1], 0, "rect"),
        ),
    );
    let document = report(&[(SLIDE, &with(far))]);
    let far = shape(&document, 0, "Far");
    assert_eq!(far.kind, "retained_opaque");
    assert!(far.warnings.contains(&format!(
        "'Far' is not previewed as a group: it places a member beyond ±{} pt",
        MAX_COORDINATE_EMU / 12_700
    )));
}

/// Writes each probe deck and GlassSlides' placement of every group member
/// beside it (`DECK.groups.json`) for `libreoffice_group_probe.py`, when
/// `GLASSSLIDES_PREVIEW_OUTPUT` names a directory.
#[test]
fn group_decks_export_for_the_libreoffice_probe() {
    let transformed = report(&[(SLIDE, &with(transformed_groups()))]);
    let anchor = shape(&transformed, 0, "Rotated").anchor.clone();
    let (moved, receipt) = transformed
        .apply(&set_geometry(
            &transformed,
            &anchor,
            SlideRect {
                rotation: 45.0,
                ..emu_box(14 * E, 4 * E, 12 * E, 4 * E)
            },
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    let decks = [
        ("groups-report.pptx", grouped_report()),
        ("groups-transforms.pptx", transformed),
        ("groups-moved.pptx", moved),
        (
            "groups-quarters.pptx",
            report(&[(SLIDE, &with(quarter_turns()))]),
        ),
    ];
    for (name, document) in &decks {
        fn leaves(shape: &SlideShape, out: &mut Vec<serde_json::Value>) {
            for member in &shape.members {
                if member.kind == "group" {
                    leaves(member, out);
                } else {
                    out.push(serde_json::json!({
                        "name": member.name, "rect": member.rect,
                        "flip_h": member.flip_h, "flip_v": member.flip_v,
                    }));
                }
            }
        }
        let groups: Vec<_> = document.descriptor().slides[0]
            .shapes
            .iter()
            .filter(|shape| shape.kind == "group")
            .map(|shape| {
                let mut members = Vec::new();
                leaves(shape, &mut members);
                serde_json::json!({"name": shape.name, "members": members})
            })
            .collect();
        assert!(!groups.is_empty(), "{name}");
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(&path, document.source_bytes()).unwrap();
            std::fs::write(
                path.with_extension("groups.json"),
                serde_json::to_string_pretty(&groups).unwrap(),
            )
            .unwrap();
            std::fs::write(path.with_extension("svg"), document.render(0).unwrap().svg).unwrap();
            std::fs::write(
                path.with_extension("png"),
                document.render_png(0, 1280).unwrap(),
            )
            .unwrap();
        }
    }
}
