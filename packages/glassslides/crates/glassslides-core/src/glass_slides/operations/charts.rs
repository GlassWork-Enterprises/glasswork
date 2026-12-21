//! `insert_chart` and `update_chart_data`: a chart drawn as shapes from a
//! data table, and that chart redrawn from a new table (see `charts`).
//!
//! A new chart goes on top of the slide as a group of its own at the
//! requested box (see `authoring::insert`), named "Chart" and its id, its
//! members taking the ids after it. Its child space is its own box, so its
//! members sit where the layout puts them. Its data goes in a new
//! `ppt/tags/tagN.xml`, with the slide's tags relationship to it and a
//! content-type override; nothing else is added. The box is laid out on
//! the EMU grid it is stored on, so a chart redrawn in the box it reopens
//! with is the chart it was.
//!
//! An update replaces the group's members with the new table's, laid out
//! in the group's current box (its child space reset to that box, its
//! rotation and flips kept), and rewrites the tag's value in its tags part
//! in place: only the slide and that part change. New members take fresh
//! ids, as new objects do. A chart whose tags part another object also
//! names refuses, since rewriting it would change that object's data too.
//! The same table in a chart already drawn as it would be is a no-op.
use super::authoring::{added_shape, first_free_id, insert, validate_box, Element};
use super::geometry::emu;
use super::patch::{
    drawingml_prefix, rewrite_attributes, rewrite_start_tag, shape_node, start_tag_len,
    ApplyContext,
};
use super::{find_slide, OpOutcome};
use crate::glass_slides::charts::{
    self, ChartColour, ChartMark, ChartMarkKind, TagsRead, LINE_WIDTH, TAGS_CONTENT_TYPE,
    WEDGE_OUTLINE,
};
use crate::glass_slides::groups::place_in;
use crate::glass_slides::parts::{all_relationships, next_part_name};
use crate::glass_slides::{
    relationships, xml, Package, SlideGeometrySource, SlideRect, SlideShape, SlidesAnchor,
    SlidesChartSpec, SlidesDocument, SlidesError, SlidesErrorKind, LIMITS,
};

/// What `insert_chart` writes.
pub(super) struct NewChart<'a> {
    pub rect: &'a SlideRect,
    pub chart: &'a SlidesChartSpec,
}

fn refused(message: impl Into<String>) -> SlidesError {
    SlidesError::new(SlidesErrorKind::RefusedEdit, message)
}

/// `rect` as the EMU it is stored in reads back.
fn on_emu_grid(rect: &SlideRect) -> SlideRect {
    let snap = |value: f64| (value * 12_700.0).round() / 12_700.0;
    SlideRect {
        x: snap(rect.x),
        y: snap(rect.y),
        width: snap(rect.width),
        height: snap(rect.height),
        rotation: rect.rotation,
    }
}

/// `rect` without its rotation: a group's child space.
fn unrotated(rect: &SlideRect) -> SlideRect {
    SlideRect {
        rotation: 0.0,
        ..*rect
    }
}

/// The chart's shapes for `chart` in `rect`, or why it cannot be drawn.
fn laid_out(chart: &SlidesChartSpec, rect: &SlideRect) -> Result<Vec<ChartMark>, SlidesError> {
    charts::check_box(rect).map_err(refused)?;
    let format = charts::check(chart).map_err(refused)?;
    Ok(charts::layout(chart, rect, &format))
}

pub(super) fn insert_chart(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    request: &NewChart,
) -> Result<OpOutcome, SlidesError> {
    find_slide(current, part)?;
    if request.rect.rotation != 0.0 {
        return Err(refused(
            "A new chart cannot be rotated: give its box a rotation of 0",
        ));
    }
    validate_box(current, request.rect)?;
    let rect = on_emu_grid(request.rect);
    let marks = laid_out(request.chart, &rect)?;
    let taken = context.taken_names()?;
    let tags = next_part_name(taken.iter().map(String::as_str), "ppt/tags", "tag");
    context.add_part(&tags, charts::tag_part(request.chart).into_bytes());
    context.add_overrides(&[(tags.clone(), TAGS_CONTENT_TYPE)])?;
    let relationship = context.add_relationship(part, "tags", &tags)?;
    let mut name = String::new();
    let outcome = insert(
        context,
        part,
        Element::Group {
            members: marks.len() as u64,
        },
        |id, [p, a, r]| {
            name = format!("Chart {id}");
            let (x, y) = (emu(rect.x), emu(rect.y));
            let (cx, cy) = (emu(rect.width), emu(rect.height));
            (
                name.clone(),
                format!(
                    r#"<{p}nvGrpSpPr><{p}cNvPr id="{id}" name="{name}"/><{p}cNvGrpSpPr/><{p}nvPr><{p}custDataLst><{p}tags {r}id="{relationship}"/></{p}custDataLst></{p}nvPr></{p}nvGrpSpPr><{p}grpSpPr><{a}xfrm><{a}off x="{x}" y="{y}"/><{a}ext cx="{cx}" cy="{cy}"/><{a}chOff x="{x}" y="{y}"/><{a}chExt cx="{cx}" cy="{cy}"/></{a}xfrm></{p}grpSpPr>{}"#,
                    members_xml(&marks, id + 1, [p, a])
                ),
            )
        },
    )?;
    within_element_budget(context, part, &name)?;
    Ok(outcome.with_note_suffix(format!(
        ", {}, its data in {tags}",
        described(request.chart, marks.len())
    )))
}

/// "a column chart of 2 series by 4 categories drawn as 21 shapes".
fn described(chart: &SlidesChartSpec, shapes: usize) -> String {
    format!(
        "a {} chart of {} series by {} categories drawn as {shapes} shapes",
        chart.kind.label(),
        chart.series.len(),
        chart.categories.len()
    )
}

/// Every object on a slide shares its part's XML element budget: refuse the
/// chart that passes it here, by name, not when the output reopens.
fn within_element_budget(
    context: &ApplyContext,
    part: &str,
    name: &str,
) -> Result<(), SlidesError> {
    xml::parse(context.package.xml(part)?).map(|_| ()).map_err(|error| {
        SlidesError::new(
            error.kind,
            format!(
                "{name} does not fit in {part}: {}; give it fewer series or categories, or put it on another slide",
                error.message
            ),
        )
    })
}

/// The members drawing `marks`, the first taking `first_id`, with the
/// prefixes `p:` and `a:` as the slide spells them.
fn members_xml(marks: &[ChartMark], first_id: u64, [p, a]: [&str; 2]) -> String {
    marks
        .iter()
        .zip(first_id..)
        .map(|(mark, id)| {
            let rect = &mark.rect;
            let transform = format!(
                r#"<{a}xfrm><{a}off x="{}" y="{}"/><{a}ext cx="{}" cy="{}"/></{a}xfrm>"#,
                emu(rect.x),
                emu(rect.y),
                emu(rect.width),
                emu(rect.height)
            );
            let solid = |colour: ChartColour| {
                format!("<{a}solidFill>{}</{a}solidFill>", colour.drawingml(a))
            };
            let outline = |width: f64, colour: ChartColour| {
                format!(
                    r#"<{a}ln w="{}" cap="rnd">{}<{a}round/></{a}ln>"#,
                    emu(width),
                    solid(colour)
                )
            };
            let rectangle = format!(r#"<{a}prstGeom prst="rect"><{a}avLst/></{a}prstGeom>"#);
            let name = xml::escape(&mark.name);
            let (text_box, properties, body) = match &mark.kind {
                ChartMarkKind::Box(colour) => (false, format!("{rectangle}{}", solid(*colour)), String::new()),
                ChartMarkKind::Label {
                    text,
                    size,
                    bold,
                    align,
                    colour,
                } => {
                    let size = (size * 100.0).round() as i64;
                    let bold = if *bold { r#" b="1""# } else { "" };
                    let run = if text.is_empty() {
                        format!(r#"<{a}endParaRPr sz="{size}"{bold}/>"#)
                    } else {
                        format!(
                            r#"<{a}r><{a}rPr sz="{size}"{bold}>{}</{a}rPr><{a}t>{}</{a}t></{a}r>"#,
                            solid(*colour),
                            xml::escape(text)
                        )
                    };
                    (
                        true,
                        format!("{rectangle}<{a}noFill/>"),
                        format!(
                            r#"<{p}txBody><{a}bodyPr wrap="none" lIns="0" tIns="0" rIns="0" bIns="0" anchor="ctr"/><{a}lstStyle/><{a}p><{a}pPr algn="{}"/>{run}</{a}p></{p}txBody>"#,
                            align.algn()
                        ),
                    )
                }
                ChartMarkKind::Line { points, colour } => {
                    let at = |(x, y): &(f64, f64)| {
                        format!(r#"<{a}pt x="{}" y="{}"/>"#, emu(*x), emu(*y))
                    };
                    let mut commands = String::new();
                    for (index, point) in points.iter().enumerate() {
                        let command = if index == 0 { "moveTo" } else { "lnTo" };
                        commands.push_str(&format!("<{a}{command}>{}</{a}{command}>", at(point)));
                    }
                    let path = format!(
                        r#"<{a}path w="{}" h="{}" fill="none">{commands}</{a}path>"#,
                        emu(rect.width),
                        emu(rect.height)
                    );
                    (
                        false,
                        format!(
                            "{}<{a}noFill/>{}",
                            custom(a, &path),
                            outline(LINE_WIDTH, *colour)
                        ),
                        String::new(),
                    )
                }
                ChartMarkKind::Wedge {
                    start,
                    sweep,
                    colour,
                } => (
                    false,
                    format!(
                        "{}{}{}",
                        custom(a, &wedge_path(a, *start, *sweep)),
                        solid(*colour),
                        outline(WEDGE_OUTLINE, ChartColour::Outline)
                    ),
                    String::new(),
                ),
            };
            let non_visual = if text_box {
                format!(r#"<{p}cNvSpPr txBox="1"/>"#)
            } else {
                format!("<{p}cNvSpPr/>")
            };
            format!(
                r#"<{p}sp><{p}nvSpPr><{p}cNvPr id="{id}" name="{name}"/>{non_visual}<{p}nvPr/></{p}nvSpPr><{p}spPr>{transform}{properties}</{p}spPr>{body}</{p}sp>"#
            )
        })
        .collect()
}

/// A custom outline holding `path`.
fn custom(a: &str, path: &str) -> String {
    format!(
        r#"<{a}custGeom><{a}avLst/><{a}gdLst/><{a}ahLst/><{a}cxnLst/><{a}rect l="0" t="0" r="r" b="b"/><{a}pathLst>{path}</{a}pathLst></{a}custGeom>"#
    )
}

/// The path space a wedge is drawn in, stretched onto its square box: a
/// circle of this diameter.
const WEDGE_SPACE: i64 = 216_000;

/// A wedge from the circle's centre to its edge at `start`, round the edge
/// clockwise through `sweep` (60,000ths of a degree), and back, its arc
/// written as arcs of at most a half turn each.
fn wedge_path(a: &str, start: i64, sweep: i64) -> String {
    let radius = WEDGE_SPACE / 2;
    let (sin, cos) = (start as f64 / 60_000.0).to_radians().sin_cos();
    let edge = |value: f64| (radius as f64 + radius as f64 * value).round() as i64;
    // Half turns, rounded up: 10,800,000 60,000ths of a degree each.
    let pieces = (sweep + 10_799_999) / 10_800_000;
    let mut arcs = String::new();
    let mut at = start;
    for piece in 1..=pieces {
        let next = start + sweep * piece / pieces;
        arcs.push_str(&format!(
            r#"<{a}arcTo wR="{radius}" hR="{radius}" stAng="{}" swAng="{}"/>"#,
            at % 21_600_000,
            next - at
        ));
        at = next;
    }
    format!(
        r#"<{a}path w="{WEDGE_SPACE}" h="{WEDGE_SPACE}"><{a}moveTo><{a}pt x="{radius}" y="{radius}"/></{a}moveTo><{a}lnTo><{a}pt x="{}" y="{}"/></{a}lnTo>{arcs}<{a}close/></{a}path>"#,
        edge(cos),
        edge(sin)
    )
}

/// `members` are the shapes `marks` lays out, in order, each placed through
/// the chart group `group`'s transform: named, boxed (to a ten-thousandth
/// of a point) and drawn as the layout says.
fn drawn_as(group: &SlideShape, members: &[SlideShape], marks: &[ChartMark]) -> bool {
    let Some(rect) = group.rect else {
        return false;
    };
    members.len() == marks.len()
        && members.iter().zip(marks).all(|(member, mark)| {
            let expected = place_in(&rect, group.flip_h, group.flip_v, &on_emu_grid(&mark.rect));
            let boxed = member.rect.is_some_and(|actual| {
                let turn = (actual.rotation - expected.rotation).rem_euclid(360.0);
                let back = 360.0 - turn;
                [
                    actual.x - expected.x,
                    actual.y - expected.y,
                    actual.width - expected.width,
                    actual.height - expected.height,
                    turn.min(back),
                ]
                .iter()
                .all(|delta| delta.abs() < 0.0001)
            });
            let drawn = match &mark.kind {
                ChartMarkKind::Box(_) => {
                    member.kind == "shape" && member.geometry == "rect" && member.fill.is_some()
                }
                ChartMarkKind::Label { text, .. } => {
                    member.kind == "text" && member.text() == *text
                }
                ChartMarkKind::Line { .. } => {
                    member.geometry == "custom" && member.path.is_some() && member.fill.is_none()
                }
                ChartMarkKind::Wedge { .. } => {
                    member.geometry == "custom" && member.path.is_some() && member.fill.is_some()
                }
            };
            member.name == mark.name && boxed && drawn
        })
}

/// The prefixes `p:` and `a:` as `node`, an object in `root`, spells them;
/// `None` when no DrawingML prefix is in scope.
fn prefixes(root: &xml::Element, node: &xml::Element) -> Option<(String, String)> {
    let p = node
        .qualified
        .rsplit_once(':')
        .map(|(prefix, _)| format!("{prefix}:"))
        .unwrap_or_default();
    let a = match drawingml_prefix(root, node)? {
        prefix if prefix.is_empty() => String::new(),
        prefix => format!("{prefix}:"),
    };
    Some((p, a))
}

/// The saved chart `chart` holds exactly the members `marks` writes, from
/// its first member's id: every colour, outline, path and run as written,
/// which the reader's view (`drawn_as`) does not all show.
fn written_as(
    document: &SlidesDocument,
    chart: &SlideShape,
    marks: &[ChartMark],
) -> Result<bool, SlidesError> {
    let Some(first) = chart
        .members
        .first()
        .and_then(|member| member.anchor.shape_id.parse::<u64>().ok())
    else {
        return Ok(false);
    };
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let source = package.xml(&chart.anchor.part)?;
    let root = xml::parse(source)?;
    let node = shape_node(&root, &chart.anchor.shape_id)?;
    Ok(prefixes(&root, node).is_some_and(|(p, a)| {
        source[node.span.clone()].contains(&members_xml(marks, first, [&p, &a]))
    }))
}

/// The reopened slide is the slide as it was plus one chart on top, named
/// for its id, at the box asked for (on the EMU grid), holding exactly the
/// table asked for and drawn as its layout says.
pub(super) fn verify_insert_chart(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    request: &NewChart,
) -> Result<bool, SlidesError> {
    let Some(shape) = added_shape(document, current, part)? else {
        return Ok(false);
    };
    let rect = on_emu_grid(request.rect);
    let marks = laid_out(request.chart, &rect)?;
    Ok(shape.kind == "chart"
        && shape.chart.as_ref() == Some(request.chart)
        && shape.name == format!("Chart {}", shape.anchor.shape_id)
        && shape.placeholder.is_none()
        && shape.geometry_source == Some(SlideGeometrySource::Explicit)
        && shape.rect == Some(rect)
        && drawn_as(shape, &shape.members, &marks)
        && written_as(document, shape, &marks)?)
}

pub(super) fn update_chart_data(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    chart: &SlidesChartSpec,
) -> Result<OpOutcome, SlidesError> {
    let shape = current.shape(anchor)?;
    let (Some(old), Some(rect)) = (shape.chart.as_ref(), shape.rect) else {
        return Err(refused(format!(
            "update_chart_data redraws a chart GlassSlides drew (kind chart); '{}' is {}",
            shape.name, shape.kind
        )));
    };
    let marks = laid_out(chart, &unrotated(&rect))?;
    if old == chart && drawn_as(shape, &shape.members, &marks) {
        return Ok(OpOutcome::Skipped);
    }
    let part = &anchor.part;
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let node = shape_node(&root, &anchor.shape_id)?;
    let rels = relationships(&context.package, part)?;
    let tag = charts::read_tag(&context.package, part, &rels, node, &mut TagsRead::new())
        .ok_or_else(|| refused(format!("'{}' has no chart data part", shape.name)))?;
    // Rewriting a tags part another object names would change its data too.
    let references = all_relationships(&context.package)?
        .iter()
        .filter(|relationship| relationship.target.as_deref() == Some(tag.part.as_str()))
        .count();
    let naming = root
        .descendants("tags")
        .filter(|tags| tags.attr("r:id") == Some(tag.relationship.as_str()))
        .count();
    if references != 1 || naming != 1 {
        return Err(refused(format!(
            "'{}' shares its chart data part {} with another object, so updating it would change that object's data too; delete the chart and insert it again",
            shape.name, tag.part
        )));
    }
    let id = first_free_id(context, part, &root)?;
    if id
        .checked_add(marks.len() as u64)
        .is_none_or(|last| last > u64::from(u32::MAX))
    {
        return Err(refused(
            "This slide has no shape ids left to redraw the chart",
        ));
    }
    let (p, a) = prefixes(&root, node)
        .ok_or_else(|| refused(format!("'{}' has no DrawingML transform", shape.name)))?;
    let malformed = || {
        SlidesError::new(
            SlidesErrorKind::Malformed,
            format!("'{}' has no group transform with a child space", shape.name),
        )
    };
    let properties = node.child("grpSpPr").ok_or_else(malformed)?;
    let transform = properties.child("xfrm").ok_or_else(malformed)?;
    let child = |name: &str| transform.child(name).ok_or_else(malformed);
    let (offset, extent) = (child("off")?, child("ext")?);
    let (child_offset, child_extent) = (child("chOff")?, child("chExt")?);
    let copy = |node: &xml::Element,
                keys: [&'static str; 2]|
     -> Result<Vec<(&'static str, String)>, SlidesError> {
        keys.iter()
            .map(|key| {
                node.attr(key)
                    .map(|value| (*key, value.to_owned()))
                    .ok_or_else(malformed)
            })
            .collect()
    };
    // The child space becomes the box itself; the box, rotation and flips
    // stay.
    let mut child_space = vec![
        (
            child_offset.span.clone(),
            rewrite_attributes(&source, child_offset, &copy(offset, ["x", "y"])?)?,
        ),
        (
            child_extent.span.clone(),
            rewrite_attributes(&source, child_extent, &copy(extent, ["cx", "cy"])?)?,
        ),
    ];
    child_space.sort_by_key(|(range, _)| range.start);
    let mut new_transform = String::new();
    let mut at = transform.span.start;
    for (range, replacement) in child_space {
        new_transform.push_str(&source[at..range.start]);
        new_transform.push_str(&replacement);
        at = range.end;
    }
    new_transform.push_str(&source[at..transform.span.end]);
    let raw = &source[node.span.clone()];
    let non_visual = node.child("nvGrpSpPr").ok_or_else(malformed)?;
    let mut group = raw[..start_tag_len(raw)?].to_owned();
    group.push_str(&source[non_visual.span.clone()]);
    group.push_str(&source[properties.span.start..transform.span.start]);
    group.push_str(&new_transform);
    group.push_str(&source[transform.span.end..properties.span.end]);
    group.push_str(&members_xml(&marks, id, [&p, &a]));
    if let Some(extensions) = node.child("extLst") {
        group.push_str(&source[extensions.span.clone()]);
    }
    group.push_str(&format!("</{}>", node.qualified));
    context.splice(part, &source, node.span.clone(), &group);
    within_element_budget(context, part, &shape.name)?;
    let tags_source = context.package.xml(&tag.part)?.to_string();
    let tags_root = xml::parse(&tags_source)?;
    let element = charts::chart_tag(&tags_root)
        .ok_or_else(|| refused(format!("{} holds no chart data", tag.part)))?;
    let (range, start) =
        rewrite_start_tag(&tags_source, element, &[("val", charts::tag_value(chart))])?;
    context.splice(&tag.part, &tags_source, range, &start);
    Ok(OpOutcome::noted(
        part,
        Some(format!(
            "redrew {} as {}, its data in {}",
            shape.name,
            described(chart, marks.len()),
            tag.part
        )),
    ))
}

/// The reopened slide is the slide as it was, except that the anchored
/// chart holds exactly the new table, drawn as its layout says in the box,
/// rotation and flips it had.
pub(super) fn verify_update_chart_data(
    document: &SlidesDocument,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    chart: &SlidesChartSpec,
) -> Result<bool, SlidesError> {
    let (before, after) = (current.shape(anchor)?, document.shape(anchor)?);
    let Some(rect) = after.rect else {
        return Ok(false);
    };
    let marks = laid_out(chart, &unrotated(&rect))?;
    // Everything else on the slide, the chart's own box and name included,
    // is as it was.
    let mut expected = find_slide(current, &anchor.part)?.clone();
    for shape in &mut expected.shapes {
        if shape.anchor == *anchor {
            shape.chart = after.chart.clone();
            shape.members = after.members.clone();
            shape.retained_text = after.retained_text.clone();
            shape.warnings = after.warnings.clone();
        }
    }
    Ok(after.kind == "chart"
        && before.kind == "chart"
        && after.chart.as_ref() == Some(chart)
        && *find_slide(document, &anchor.part)? == expected
        && drawn_as(after, &after.members, &marks)
        && written_as(document, after, &marks)?)
}

#[cfg(test)]
mod tests {
    use super::{verify_insert_chart, verify_update_chart_data, NewChart};
    use crate::glass_slides::{
        Package, SlideRect, SlidesChartKind, SlidesChartSeries, SlidesChartSpec, SlidesDocument,
        SlidesOperation, SlidesTransaction, LIMITS,
    };
    use crate::opc_package::{self, PartPatches};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");
    const SLIDE: &str = "ppt/slides/slide1.xml";
    const TAGS: &str = "ppt/tags/tag1.xml";
    const RECT: SlideRect = SlideRect {
        x: 60.0,
        y: 150.0,
        width: 420.0,
        height: 230.0,
        rotation: 0.0,
    };

    fn chart(kind: SlidesChartKind, series: &[(&str, &[f64])]) -> SlidesChartSpec {
        SlidesChartSpec {
            kind,
            title: Some("Revenue".into()),
            categories: vec!["North".into(), "South".into()],
            series: series
                .iter()
                .map(|(name, values)| SlidesChartSeries {
                    name: (*name).into(),
                    values: values.to_vec(),
                })
                .collect(),
            number_format: None,
        }
    }

    fn applied(source: &SlidesDocument, operation: SlidesOperation) -> SlidesDocument {
        let (output, receipt) = source
            .apply(&SlidesTransaction {
                base_revision: source.revision().clone(),
                actor: None,
                edits: vec![operation],
            })
            .unwrap();
        assert!(receipt.verification.passed);
        output
    }

    /// `document` with `find` replaced once in `part`, or, with `member`,
    /// once inside the chart member of that name.
    fn tampered(
        document: &SlidesDocument,
        part: &str,
        member: Option<&str>,
        find: &str,
        replace: &str,
    ) -> SlidesDocument {
        let package = Package::open(document.source_bytes(), LIMITS).unwrap();
        let xml = package.xml(part).unwrap();
        let (start, end) = match member {
            Some(name) => {
                let at = xml.find(&format!(r#"name="{name}""#)).unwrap();
                let start = xml[..at].rfind("<p:sp>").unwrap();
                (start, at + xml[at..].find("</p:sp>").unwrap())
            }
            None => (0, xml.len()),
        };
        let at = start + xml[start..end].find(find).expect(find);
        let edited = format!("{}{replace}{}", &xml[..at], &xml[at + find.len()..]);
        let patches: PartPatches = [(part.to_owned(), Some(edited.into_bytes()))]
            .into_iter()
            .collect();
        SlidesDocument::open(opc_package::save_patched(document.source_bytes(), &patches).unwrap())
            .unwrap()
    }

    /// Verification reads the reopened deck: a deck without the chart, or
    /// with its table, name or any member written otherwise, fails.
    #[test]
    fn a_chart_drawn_otherwise_fails_verification() {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let spec = chart(
            SlidesChartKind::Column,
            &[("FY24", &[120.0, 95.5]), ("FY25", &[131.0, 102.0])],
        );
        let request = NewChart {
            rect: &RECT,
            chart: &spec,
        };
        let output = applied(
            &source,
            SlidesOperation::InsertChart {
                part: SLIDE.into(),
                rect: RECT,
                chart: spec.clone(),
            },
        );
        assert!(verify_insert_chart(&output, &source, SLIDE, &request).unwrap());
        for (index, deck) in [
            source.clone(),
            tampered(&output, TAGS, None, "95.5", "95.6"),
            tampered(
                &output,
                SLIDE,
                None,
                r#"name="Chart 6""#,
                r#"name="Chart 60""#,
            ),
            tampered(
                &output,
                SLIDE,
                Some("Bar 1.1"),
                r#"<a:off x=""#,
                r#"<a:off x="1"#,
            ),
            tampered(
                &output,
                SLIDE,
                Some("Bar 2.2"),
                r#"name="Bar 2.2""#,
                r#"name="Bar 2.3""#,
            ),
            tampered(&output, SLIDE, Some("Bar 1.2"), "accent1", "accent3"),
            tampered(
                &output,
                SLIDE,
                Some("Value label 2"),
                r#"sz="900""#,
                r#"sz="1000""#,
            ),
            tampered(&output, SLIDE, Some("Category label 2"), ">South<", ">Sud<"),
            // Members written exactly, but placed elsewhere by the group.
            tampered(&output, SLIDE, None, r#"<a:chOff x=""#, r#"<a:chOff x="1"#),
            tampered(
                &output,
                SLIDE,
                None,
                "Revenue increased 12%",
                "Revenue increased 13%",
            ),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_insert_chart(deck, &source, SLIDE, &request).unwrap(),
                "tampered deck {index} passed"
            );
        }
    }

    /// An update is verified the same way, and the rest of its slide must be
    /// as it was.
    #[test]
    fn a_chart_redrawn_otherwise_fails_verification() {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let charted = applied(
            &source,
            SlidesOperation::InsertChart {
                part: SLIDE.into(),
                rect: RECT,
                chart: chart(SlidesChartKind::Column, &[("FY24", &[120.0, 95.5])]),
            },
        );
        let anchor = charted.descriptor().slides[0]
            .shapes
            .last()
            .unwrap()
            .anchor
            .clone();
        let pie = chart(SlidesChartKind::Pie, &[("Share", &[60.0, 40.0])]);
        let output = applied(
            &charted,
            SlidesOperation::UpdateChartData {
                anchor: anchor.clone(),
                chart: pie.clone(),
            },
        );
        assert!(verify_update_chart_data(&output, &charted, &anchor, &pie).unwrap());
        for (index, deck) in [
            charted.clone(),
            tampered(&output, TAGS, None, "60.0", "61.0"),
            tampered(
                &output,
                SLIDE,
                Some("Wedge 2"),
                r#"<a:off x=""#,
                r#"<a:off x="1"#,
            ),
            tampered(
                &output,
                SLIDE,
                Some("Wedge 1"),
                "<a:arcTo",
                "<a:lnTo><a:pt x=\"0\" y=\"0\"/></a:lnTo><a:arcTo",
            ),
            tampered(&output, SLIDE, None, r#"<a:chOff x=""#, r#"<a:chOff x="1"#),
            tampered(
                &output,
                SLIDE,
                None,
                "Revenue increased 12%",
                "Revenue increased 13%",
            ),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_update_chart_data(deck, &charted, &anchor, &pie).unwrap_or(false),
                "tampered deck {index} passed"
            );
        }
    }
}
