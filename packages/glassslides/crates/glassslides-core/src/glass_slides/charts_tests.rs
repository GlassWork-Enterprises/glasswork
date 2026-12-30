//! Charts drawn as shapes: `insert_chart` and `update_chart_data` on the
//! real corpus, what the chart reopens as and draws, what else stays
//! byte-identical, refusals and bounds, unreadable or hostile chart data,
//! custom outlines outside charts, search and replay.
use super::limits::{
    MAX_CHART_DATA_BYTES, MAX_CHART_LABEL_CHARS, MAX_CHART_POINTS, MAX_CHART_SERIES,
    MAX_CHART_VALUE, MAX_COORDINATE_EMU, MAX_PATH_COMMANDS, MAX_RETAINED_TEXT_CHARS,
};
use super::structure_tests::{apply, assert_refused, patched, REPORT, SLIDE_1};
use super::*;
use crate::opc_package::{save_patched, PartPatches};

/// Applying `edits` to `source` refuses, quoting `quoted`.
fn refuses(source: &[u8], edits: Vec<SlidesOperation>, quoted: &str) {
    assert_refused(apply(source, edits), quoted);
}

const TAGS: &str = "ppt/tags/tag1.xml";
const BOX: SlideRect = SlideRect {
    x: 60.0,
    y: 150.0,
    width: 420.0,
    height: 230.0,
    rotation: 0.0,
};

fn spec(kind: SlidesChartKind, series: &[(&str, &[f64])], categories: &[&str]) -> SlidesChartSpec {
    SlidesChartSpec {
        kind,
        title: Some("Revenue by region".into()),
        categories: categories.iter().map(|text| (*text).to_owned()).collect(),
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

const REGIONS: &[&str] = &["North", "South", "East", "West"];

pub(super) fn revenue() -> SlidesChartSpec {
    spec(
        SlidesChartKind::Column,
        &[
            ("FY24", &[120.0, 95.5, 143.0, 88.0]),
            ("FY25", &[131.0, 102.0, 150.0, -12.0]),
        ],
        REGIONS,
    )
}

fn share() -> SlidesChartSpec {
    spec(
        SlidesChartKind::Pie,
        &[("Share", &[45.0, 25.0, 20.0, 10.0])],
        REGIONS,
    )
}

pub(super) fn insert(chart: SlidesChartSpec) -> SlidesOperation {
    SlidesOperation::InsertChart {
        part: SLIDE_1.into(),
        rect: BOX,
        chart,
    }
}

fn update(document: &SlidesDocument, chart: SlidesChartSpec) -> SlidesOperation {
    SlidesOperation::UpdateChartData {
        anchor: last(document).anchor.clone(),
        chart,
    }
}

/// Slide 1's top object.
fn last(document: &SlidesDocument) -> &SlideShape {
    document.descriptor().slides[0].shapes.last().unwrap()
}

/// `document` with `edits` applied as one transaction.
fn then(
    document: &SlidesDocument,
    edits: Vec<SlidesOperation>,
) -> Result<(SlidesDocument, SlidesEditReceipt), SlidesError> {
    document.apply(&SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Chart test".into()),
        edits,
    })
}

fn charted(chart: SlidesChartSpec) -> SlidesDocument {
    let (document, receipt) = apply(REPORT, vec![insert(chart)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    document
}

fn part_xml(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// `document` with `part` replaced by `xml`, outside any operation.
fn with_part(document: &SlidesDocument, part: &str, xml: Vec<u8>) -> Vec<u8> {
    let mut patches = PartPatches::new();
    patches.insert(part.into(), Some(xml));
    save_patched(document.source_bytes(), &patches).unwrap()
}

/// Dashed placeholder boxes in slide 1's preview: retained objects.
fn retained_boxes(document: &SlidesDocument) -> usize {
    document
        .render(0)
        .unwrap()
        .svg
        .matches("stroke-dasharray")
        .count()
}

/// The acceptance case: a two-series column chart on report slide 1
/// reopens as a `chart` on top, "Chart 6", at its box, holding exactly the
/// table it was given, drawn as shapes the preview draws. Only slide 1, its
/// relationships and the content types change, and one tags part is added.
#[test]
fn a_column_chart_on_report_slide_one_reopens_as_a_chart_with_its_table() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (output, receipt) = apply(REPORT, vec![insert(revenue())]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let chart = last(&output);
    assert_eq!(
        (chart.name.as_str(), chart.kind.as_str()),
        ("Chart 6", "chart")
    );
    assert_eq!(chart.chart.as_ref(), Some(&revenue()));
    assert_eq!(chart.rect, Some(BOX));
    assert_eq!(chart.opaque_kind, None);
    assert!(chart.geometry_editable);
    assert!(!chart.editable_text);
    assert_eq!(
        receipt.created_shapes,
        [SlidesAnchor {
            part: SLIDE_1.into(),
            shape_id: "6".into()
        }]
    );
    // 2 series by 4 categories: 8 bars, a title, a legend of two, value
    // labels and gridlines for each tick but zero, the axis line and four
    // category labels. Members take the ids after the chart's.
    let names: Vec<&str> = chart.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names.iter().filter(|name| name.starts_with("Bar ")).count(),
        8
    );
    assert!(names.contains(&"Chart title") && names.contains(&"Legend label 2"));
    assert_eq!(
        chart
            .members
            .iter()
            .map(|m| m.anchor.shape_id.as_str())
            .collect::<Vec<_>>(),
        (7..7 + chart.members.len())
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
    );
    assert!(chart
        .members
        .iter()
        .all(|member| member.opaque_kind.is_none()));
    let labels: Vec<String> = chart
        .members
        .iter()
        .filter(|member| member.name.starts_with("Value label"))
        .map(SlideShape::text)
        .collect();
    assert_eq!(labels, ["-50", "0", "50", "100", "150"]);
    assert_eq!(
        chart.retained_text,
        "Revenue by region\nFY24\nFY25\nNorth\nSouth\nEast\nWest"
    );
    // The receipt snapshots leave the table and members out.
    let after = receipt.after[0].shapes.last().unwrap();
    assert_eq!((after.chart.as_ref(), after.members.len()), (None, 0));
    let checks = receipt.verification.checks.join("\n");
    assert!(
        checks.contains("a column chart of 2 series by 4 categories drawn as")
            && checks.contains("its data in ppt/tags/tag1.xml"),
        "{checks}"
    );
    // What changed: the slide, its relationships, the content types, and
    // the new tags part.
    let preservation = &receipt.preservation;
    assert_eq!(preservation.parts_added, [TAGS]);
    let mut patched_parts = preservation.parts_patched.clone();
    patched_parts.sort();
    assert_eq!(
        patched_parts,
        [
            "[Content_Types].xml",
            "ppt/slides/_rels/slide1.xml.rels",
            SLIDE_1
        ]
    );
    assert!(preservation.untouched_parts_byte_identical);
    assert!(part_xml(&output, "[Content_Types].xml").contains(
        r#"<Override PartName="/ppt/tags/tag1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tags+xml"/>"#
    ));
    assert!(part_xml(&output, "ppt/slides/_rels/slide1.xml.rels")
        .contains(r#"Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tags" Target="../tags/tag1.xml""#));
    assert!(part_xml(&output, TAGS).contains(
        r#"<p:tag name="GLASSSLIDES_CHART_V1" val="{&quot;kind&quot;:&quot;column&quot;"#
    ));
    // The other objects reopen as they were, and the preview boxes nothing
    // new as retained.
    assert_eq!(
        output.descriptor().slides[0].shapes[..source.descriptor().slides[0].shapes.len()],
        source.descriptor().slides[0].shapes[..]
    );
    assert_eq!(retained_boxes(&output), retained_boxes(&source));
}

/// Every kind previews as shapes: bars as filled rectangles, lines as
/// stroked custom outlines, pie wedges as filled custom outlines whose arcs
/// the SVG draws, and nothing as a retained box.
#[test]
fn each_chart_kind_previews_its_shapes_and_no_retained_box() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let two = [
        ("FY24", &[120.0, 95.5, 143.0, 88.0][..]),
        ("FY25", &[131.0, 102.0, 150.0, 97.0][..]),
    ];
    for (chart, custom) in [
        (spec(SlidesChartKind::Bar, &two, REGIONS), 0),
        (spec(SlidesChartKind::Column, &two, REGIONS), 0),
        (spec(SlidesChartKind::Line, &two, REGIONS), 2),
        (share(), 4),
    ] {
        let output = charted(chart.clone());
        let shape = last(&output);
        assert_eq!(shape.kind, "chart", "{:?}", shape.warnings);
        assert!(shape.warnings.is_empty(), "{:?}", shape.warnings);
        let outlines: Vec<&SlideShape> = shape
            .members
            .iter()
            .filter(|member| member.geometry == "custom")
            .collect();
        assert_eq!(outlines.len(), custom, "{:?}", chart.kind);
        assert!(outlines.iter().all(|member| member.path.is_some()));
        assert_eq!(retained_boxes(&output), retained_boxes(&source));
        let svg = output.render(0).unwrap().svg;
        match chart.kind {
            // Lines are stroked 2 pt in the series colour and not filled.
            SlidesChartKind::Line => assert_eq!(
                svg.matches(r##"fill="none" stroke="#"##).count(),
                2,
                "{svg}"
            ),
            // Wedges: centre, edge, clockwise arcs (a half turn at most),
            // closed, filled and outlined in white.
            SlidesChartKind::Pie => {
                assert_eq!(
                    svg.matches(r##"stroke="#FFFFFF" stroke-width="1""##)
                        .count(),
                    4
                );
                assert!(svg.contains(" A"), "{svg}");
                assert!(svg.matches(" 0 0 1 ").count() >= 4, "{svg}");
            }
            _ => assert!(!svg.contains("<path")),
        }
    }
}

/// The pie's wedges share out its circle exactly, clockwise from twelve
/// o'clock, and a wedge past a half turn is written, and drawn, as two
/// arcs. A lone value draws the whole circle.
#[test]
fn pie_wedges_close_the_circle_and_split_past_a_half_turn() {
    let output = charted(spec(
        SlidesChartKind::Pie,
        &[("Share", &[70.0, 0.0, 30.0])],
        &["Core", "Empty", "Other"],
    ));
    let xml = part_xml(&output, SLIDE_1);
    let arcs: Vec<(i64, i64)> = xml
        .split("<a:arcTo ")
        .skip(1)
        .map(|arc| {
            let number = |key: &str| {
                arc.split(&format!("{key}=\""))
                    .nth(1)
                    .and_then(|rest| rest.split('"').next())
                    .unwrap()
                    .parse::<i64>()
                    .unwrap()
            };
            (number("stAng"), number("swAng"))
        })
        .collect();
    // 70% is 252°, written as two arcs of 126°; the empty category has no
    // wedge; 30% is 108°, ending back at twelve o'clock.
    assert_eq!(
        arcs,
        [
            (16_200_000, 7_560_000),
            (2_160_000, 7_560_000),
            (9_720_000, 6_480_000)
        ]
    );
    let wedges: Vec<&str> = last(&output)
        .members
        .iter()
        .filter(|member| member.geometry == "custom")
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(wedges, ["Wedge 1", "Wedge 3"]);
    let whole = charted(spec(SlidesChartKind::Pie, &[("All", &[5.0])], &["All"]));
    let svg = whole.render(0).unwrap().svg;
    let wedge = svg
        .split("<path d=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();
    // Centre, the top of the circle, two half turns back to it.
    assert_eq!(wedge.matches('A').count(), 2, "{wedge}");
}

/// The other acceptance case: a chart's new table redraws it in place. Its
/// id, name and box stay; its members and table are the new ones; and only
/// slide 1 and its tags part change.
#[test]
fn updating_chart_data_rewrites_only_the_slide_and_its_tag_part() {
    let charted = charted(revenue());
    let before = last(&charted).clone();
    let (output, receipt) = then(&charted, vec![update(&charted, share())]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let after = last(&output);
    assert_eq!(after.chart.as_ref(), Some(&share()));
    assert_eq!(
        (&after.anchor, &after.name, after.rect),
        (&before.anchor, &before.name, before.rect)
    );
    assert!(after.members.iter().any(|member| member.name == "Wedge 1"));
    assert!(!after
        .members
        .iter()
        .any(|member| member.name.starts_with("Bar ")));
    // Members take fresh ids past every id the slide used.
    let highest = before
        .members
        .iter()
        .map(|member| member.anchor.shape_id.parse::<u64>().unwrap())
        .max()
        .unwrap();
    assert_eq!(after.members[0].anchor.shape_id, (highest + 1).to_string());
    let mut changed = receipt.preservation.parts_patched.clone();
    changed.sort();
    assert_eq!(changed, [SLIDE_1, TAGS]);
    assert!(receipt.preservation.parts_added.is_empty());
    assert!(receipt.preservation.parts_removed.is_empty());
    assert!(receipt.verification.checks[0]
        .contains("redrew Chart 6 as a pie chart of 1 series by 4 categories drawn as"));
    assert!(part_xml(&output, TAGS).contains("&quot;kind&quot;:&quot;pie&quot;"));
    // The rest of the slide is as it was.
    let count = charted.descriptor().slides[0].shapes.len();
    assert_eq!(
        output.descriptor().slides[0].shapes[..count - 1],
        charted.descriptor().slides[0].shapes[..count - 1]
    );
}

/// The same table in a chart already drawn as it would be changes nothing,
/// so the transaction ships no edit; a moved chart is still drawn as it
/// would be there.
#[test]
fn the_same_table_in_an_unchanged_chart_is_a_no_op() {
    let charted = charted(revenue());
    let (_, receipt) = then(&charted, vec![update(&charted, revenue())]).unwrap();
    assert!(!receipt.verification.passed);
    assert!(receipt.verification.checks[0].contains("changed nothing"));
    let moved = SlideRect {
        x: 100.0,
        y: 120.0,
        ..BOX
    };
    let (moved, _) = then(
        &charted,
        vec![SlidesOperation::SetGeometry {
            anchor: last(&charted).anchor.clone(),
            rect: moved,
        }],
    )
    .unwrap();
    let (_, receipt) = then(&moved, vec![update(&moved, revenue())]).unwrap();
    assert!(!receipt.verification.passed);
}

/// A chart resized as a group scales its members, labels and all; the
/// same table then redraws it for its new box, and a turned chart keeps its
/// turn, its members turned with it.
#[test]
fn a_resized_or_turned_chart_redraws_in_its_current_box() {
    let charted = charted(revenue());
    let anchor = last(&charted).anchor.clone();
    let bigger = SlideRect {
        x: 40.0,
        y: 100.0,
        width: 600.0,
        height: 280.0,
        rotation: 30.0,
    };
    let (resized, _) = then(
        &charted,
        vec![SlidesOperation::SetGeometry {
            anchor: anchor.clone(),
            rect: bigger,
        }],
    )
    .unwrap();
    let scaled = last(&resized).members[0].rect.unwrap();
    let (output, receipt) = then(&resized, vec![update(&resized, revenue())]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let chart = last(&output);
    assert_eq!(chart.rect, Some(bigger));
    let redrawn = chart.members[0].rect.unwrap();
    assert_ne!(redrawn, scaled);
    assert!(chart
        .members
        .iter()
        .all(|member| (member.rect.unwrap().rotation - 30.0).abs() < 1e-9));
    // Its child space is now its box: redrawing it again changes nothing.
    let xml = part_xml(&output, SLIDE_1);
    assert!(xml.contains(r#"<a:off x="508000" y="1270000"/><a:ext cx="7620000" cy="3556000"/><a:chOff x="508000" y="1270000"/><a:chExt cx="7620000" cy="3556000"/>"#));
    let (_, receipt) = then(&output, vec![update(&output, revenue())]).unwrap();
    assert!(!receipt.verification.passed);
}

/// Tables and boxes a chart cannot draw refuse, naming the bound, and
/// write nothing; so do anchors that are not charts.
#[test]
fn chart_tables_and_boxes_out_of_bounds_refuse() {
    let with = |edit: fn(&mut SlidesChartSpec)| {
        let mut chart = revenue();
        edit(&mut chart);
        insert(chart)
    };
    let cases: Vec<(SlidesOperation, &str)> = vec![
        (
            with(|chart| {
                chart.series = (0..13)
                    .map(|index| SlidesChartSeries {
                        name: format!("S{index}"),
                        values: vec![1.0; 4],
                    })
                    .collect()
            }),
            "1 to 12 series; this one has 13",
        ),
        (
            with(|chart| chart.series.clear()),
            "1 to 12 series; this one has 0",
        ),
        (
            with(|chart| {
                chart.categories = vec!["c".into(); 201];
                for series in &mut chart.series {
                    series.values = vec![1.0; 201];
                }
            }),
            "1 to 200 categories; this one has 201",
        ),
        (
            with(|chart| chart.series[1].values.pop().map(drop).unwrap_or_default()),
            "Series 'FY25' has 3 values for 4 categories",
        ),
        (
            with(|chart| chart.series[0].values[0] = f64::NAN),
            "not a number within ±1e15",
        ),
        (
            with(|chart| chart.series[0].values[0] = 2e15),
            "not a number within ±1e15",
        ),
        (
            with(|chart| chart.title = Some("x".repeat(101))),
            "at most 100 characters",
        ),
        (
            with(|chart| chart.categories[0] = "North\nEast".into()),
            "without control characters",
        ),
        (
            with(|chart| chart.series[0].name = "FY\u{FFFF}".into()),
            "U+FFFE or U+FFFF",
        ),
        (
            with(|chart| chart.number_format = Some("0\u{FFFE}".into())),
            "is not one GlassSlides writes",
        ),
        (
            with(|chart| {
                chart.kind = SlidesChartKind::Line;
                chart.categories.truncate(1);
                for series in &mut chart.series {
                    series.values.truncate(1);
                }
            }),
            "at least two categories",
        ),
        (
            with(|chart| chart.kind = SlidesChartKind::Pie),
            "exactly one series",
        ),
        (
            insert(spec(
                SlidesChartKind::Pie,
                &[("s", &[3.0, -1.0])],
                &["a", "b"],
            )),
            "must not be negative",
        ),
        (
            insert(spec(
                SlidesChartKind::Pie,
                &[("s", &[0.0, 0.0])],
                &["a", "b"],
            )),
            "at least one must be above zero",
        ),
        (
            with(|chart| chart.number_format = Some("0.0000000".into())),
            "is not one GlassSlides writes",
        ),
        (
            with(|chart| chart.number_format = Some("0;(0)".into())),
            "is not one GlassSlides writes",
        ),
        (
            with(|chart| chart.number_format = Some("\"x\"0".into())),
            "is not one GlassSlides writes",
        ),
        (
            SlidesOperation::InsertChart {
                part: SLIDE_1.into(),
                rect: SlideRect {
                    width: 143.0,
                    ..BOX
                },
                chart: revenue(),
            },
            "at least 144 by 108 points",
        ),
        (
            SlidesOperation::InsertChart {
                part: SLIDE_1.into(),
                rect: SlideRect {
                    rotation: 15.0,
                    ..BOX
                },
                chart: revenue(),
            },
            "cannot be rotated",
        ),
        (
            SlidesOperation::InsertChart {
                part: SLIDE_1.into(),
                rect: SlideRect { x: 600.0, ..BOX },
                chart: revenue(),
            },
            "must lie on the slide",
        ),
        (
            SlidesOperation::UpdateChartData {
                anchor: SlidesAnchor {
                    part: SLIDE_1.into(),
                    shape_id: "2".into(),
                },
                chart: revenue(),
            },
            "redraws a chart GlassSlides drew (kind chart)",
        ),
    ];
    for (operation, quoted) in cases {
        refuses(REPORT, vec![operation], quoted);
    }
}

/// A chart's data part the reader will not read, however it got that way,
/// leaves the group a group, with a warning, and the deck still opens: a
/// part over the data bound, JSON nested past the spec, unknown fields, a
/// table past the series bound, a part that is not a tag list, and data
/// that is not JSON.
#[test]
fn unreadable_or_hostile_chart_data_previews_as_a_group_with_a_warning() {
    let charted = charted(revenue());
    let tag = |value: &str| {
        format!(
            r#"<p:tagLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:tag name="GLASSSLIDES_CHART_V1" val="{}"/></p:tagLst>"#,
            xml::escape(value)
        )
        .into_bytes()
    };
    let thirteen = serde_json::json!({
        "kind": "column", "categories": ["a"],
        "series": (0..13).map(|index| serde_json::json!({"name": index.to_string(), "values": [1]})).collect::<Vec<_>>()
    })
    .to_string();
    let oversized = {
        let mut value = serde_json::to_value(revenue()).unwrap();
        value["title"] = serde_json::json!("x".repeat(MAX_CHART_DATA_BYTES));
        tag(&value.to_string())
    };
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (oversized, "exceeds 512 KiB"),
        (tag(&"[".repeat(100_000)), "is not a chart table"),
        (
            tag(r#"{"kind":"column","categories":["a"],"series":[{"name":"s","values":[1]}],"script":"x"}"#),
            "unknown field `script`",
        ),
        (tag(&thirteen), "cannot be drawn (A chart needs 1 to 12 series"),
        (
            br#"<p:other xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" name="GLASSSLIDES_CHART_V1"/>"#.to_vec(),
            "is not a tag list",
        ),
        (tag("not json"), "is not a chart table"),
        (b"GLASSSLIDES_CHART_V1 \xff".to_vec(), "is not UTF-8"),
    ];
    for (bytes, quoted) in cases {
        let document = SlidesDocument::open(with_part(&charted, TAGS, bytes)).unwrap();
        let shape = last(&document);
        assert_eq!(shape.kind, "group", "{quoted}");
        assert_eq!(shape.chart, None);
        let warning = shape
            .warnings
            .iter()
            .find(|warning| warning.contains("holds GlassSlides chart data that is not read"))
            .unwrap_or_else(|| panic!("no warning for {quoted}: {:?}", shape.warnings));
        assert!(warning.contains(quoted), "{warning}");
        // Its wedges or lines, if any, are not drawn outside a chart.
        refuses(
            document.source_bytes(),
            vec![update(&document, revenue())],
            "is group",
        );
    }
}

/// The slide's relationships file, where a chart's tags relationship sits.
const SLIDE_1_RELS: &str = "ppt/slides/_rels/slide1.xml.rels";

/// A group's tags reference counts only through an internal `tags`
/// relationship, and only the first reference counts: one naming the chart
/// data part through an image relationship, through an external one, or
/// after a first that is not chart data leaves the group a plain group,
/// without a chart or a chart warning.
#[test]
fn chart_data_counts_only_through_the_first_internal_tags_relationship() {
    let charted = charted(revenue());
    let xml = part_xml(&charted, SLIDE_1);
    let reference = {
        let start = xml.find(r#"<p:tags r:id=""#).unwrap();
        &xml[start..start + xml[start..].find("/>").unwrap() + 2]
    };
    let relationships = concat!(
        r#"<Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../tags/tag1.xml"/>"#,
        r#"<Relationship Id="rId91" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tags" Target="../tags/tag1.xml" TargetMode="External"/>"#,
        "</Relationships>"
    );
    for (references, case) in [
        (r#"<p:tags r:id="rId90"/>"#.to_owned(), "image relationship"),
        (
            r#"<p:tags r:id="rId91"/>"#.to_owned(),
            "external relationship",
        ),
        (
            format!(r#"<p:tags r:id="rId90"/>{reference}"#),
            "second reference",
        ),
    ] {
        let source = patched(
            charted.source_bytes(),
            &[
                (SLIDE_1, reference, &references),
                (SLIDE_1_RELS, "</Relationships>", relationships),
            ],
        );
        let document = SlidesDocument::open(source).unwrap();
        let group = last(&document);
        assert_eq!(
            (group.kind.as_str(), group.chart.as_ref()),
            ("group", None),
            "{case}"
        );
        assert!(
            !group
                .warnings
                .iter()
                .any(|warning| warning.contains("chart data")),
            "{case}: {:?}",
            group.warnings
        );
    }
}

/// A tags part backs the group that first named it in an open, however
/// often that group is read again (a master is, beneath each layout that
/// recolours it), and no other group.
#[test]
fn a_tags_part_backs_the_group_that_named_it_again_and_no_other() {
    let charted = charted(revenue());
    let package = Package::open(charted.source_bytes(), LIMITS).unwrap();
    let rels = relationships(&package, SLIDE_1).unwrap();
    let chart = |root: &xml::Element| -> xml::Element {
        root.descendants("grpSp")
            .find(|group| {
                group
                    .first("cNvPr")
                    .and_then(|identity| identity.attr("name"))
                    == Some("Chart 6")
            })
            .unwrap()
            .clone()
    };
    let xml = package.xml(SLIDE_1).unwrap();
    let group = chart(&xml::parse(xml).unwrap());
    // The same group, read again from a second parse of its part.
    let again = chart(&xml::parse(xml).unwrap());
    // The same XML at another place is another group.
    let copy = chart(
        &xml::parse(&format!(
            r#"<p:wrap xmlns:p="p" xmlns:r="r"><p:spare/>{}</p:wrap>"#,
            &xml[group.span.clone()]
        ))
        .unwrap(),
    );
    let mut read = charts::TagsRead::new();
    let mut spec = |node: &xml::Element| {
        charts::read_tag(&package, SLIDE_1, &rels, node, &mut read)
            .unwrap()
            .spec
    };
    assert_eq!(spec(&group), Ok(revenue()));
    assert_eq!(spec(&again), Ok(revenue()));
    assert_eq!(
        spec(&copy),
        Err("another group already names its data part ppt/tags/tag1.xml".into())
    );
}

/// A deck naming one large tags part from many groups reads the part once:
/// the open costs about what it costs with those groups naming nothing,
/// rather than a read of the part per group. Timed as a ratio against that
/// deck on the same machine, the faster of three opens each.
#[test]
fn many_groups_naming_one_large_tags_part_read_it_once() {
    const GROUPS: usize = 200;
    let charted = charted(revenue());
    let xml = part_xml(&charted, SLIDE_1);
    let relationship = {
        let start = xml.find(r#"<p:tags r:id=""#).unwrap() + r#"<p:tags r:id=""#.len();
        xml[start..start + xml[start..].find('"').unwrap()].to_owned()
    };
    // Eight MiB of tags that are not chart data, which the chart's group
    // still names, so both decks read the part at least once.
    let large = format!(
        r#"<p:tagLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:tag name="OTHER" val="{}"/></p:tagLst>"#,
        "x".repeat(8 * 1024 * 1024)
    );
    let base = with_part(&charted, TAGS, large.into_bytes());
    let deck = |tagged: bool| {
        let groups: String = (0..GROUPS)
            .map(|index| {
                let data = if tagged {
                    format!(
                        r#"<p:custDataLst><p:tags r:id="{relationship}"/></p:custDataLst>"#
                    )
                } else {
                    String::new()
                };
                format!(
                    r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{}" name="G{index}"/><p:cNvGrpSpPr/><p:nvPr>{data}</p:nvPr></p:nvGrpSpPr><p:grpSpPr/></p:grpSp>"#,
                    5000 + index
                )
            })
            .collect();
        patched(
            &base,
            &[(SLIDE_1, "</p:spTree>", &format!("{groups}</p:spTree>"))],
        )
    };
    let fastest = |source: Vec<u8>| {
        (0..3)
            .map(|_| {
                let started = std::time::Instant::now();
                let document = SlidesDocument::open(source.clone()).unwrap();
                let elapsed = started.elapsed();
                assert!(document.descriptor().slides[0]
                    .shapes
                    .iter()
                    .all(|shape| shape.chart.is_none()));
                elapsed
            })
            .min()
            .unwrap()
    };
    let (untagged, tagged) = (fastest(deck(false)), fastest(deck(true)));
    assert!(
        tagged < untagged * 3,
        "{GROUPS} groups naming one 8 MiB tags part opened in {tagged:?}, against {untagged:?} naming none"
    );
}

/// A custom outline is drawn only inside a chart: the same wedge outside
/// one, on the slide or in a group without chart data, stays retained.
#[test]
fn custom_outlines_outside_a_chart_stay_retained() {
    let charted = charted(share());
    let xml = part_xml(&charted, SLIDE_1);
    let start = xml
        .find(r#"<p:sp><p:nvSpPr><p:cNvPr id="7" name="Wedge 1"/>"#)
        .unwrap();
    let end = start + xml[start..].find("</p:sp>").unwrap() + "</p:sp>".len();
    let wedge =
        xml[start..end].replace(r#"id="7" name="Wedge 1""#, r#"id="900" name="Loose wedge""#);
    let loose = patched(
        charted.source_bytes(),
        &[(SLIDE_1, "</p:spTree>", &format!("{wedge}</p:spTree>"))],
    );
    let document = SlidesDocument::open(loose).unwrap();
    let shape = last(&document);
    assert_eq!(shape.name, "Loose wedge");
    assert_eq!(shape.opaque_kind, Some(SlidesOpaqueKind::CustomGeometry));
    assert!(shape.path.is_none());
    // Without its tags reference the chart is a group, and its wedges are
    // retained members.
    let tags = &xml[xml.find("<p:custDataLst>").unwrap()..xml.find("</p:custDataLst>").unwrap()];
    let untagged = patched(
        charted.source_bytes(),
        &[(SLIDE_1, &format!("{tags}</p:custDataLst>"), "")],
    );
    let document = SlidesDocument::open(untagged).unwrap();
    let group = last(&document);
    assert_eq!((group.kind.as_str(), group.chart.as_ref()), ("group", None));
    assert!(group
        .members
        .iter()
        .filter(|member| member.name.starts_with("Wedge"))
        .all(|member| member.opaque_kind == Some(SlidesOpaqueKind::CustomGeometry)));
}

/// Inside a chart, an outline that names a geometry guide, uses a command
/// the preview does not draw, or runs past `MAX_PATH_COMMANDS` stays
/// retained, with the reason; the chart still reads as a chart.
#[test]
fn chart_outlines_the_preview_cannot_draw_stay_retained_with_a_reason() {
    let charted = charted(share());
    for (find, replace, quoted) in [
        (
            r#"stAng="16200000""#,
            r#"stAng="adj1""#,
            "is a geometry guide or out of range",
        ),
        (
            "<a:close/>",
            "<a:close/><a:cubicBezTo/>",
            "does not draw (cubicBezTo)",
        ),
        (
            "<a:close/>",
            "<a:close/><a:lnTo/>",
            "has a lnTo without one point",
        ),
        (
            "<a:close/>",
            &"<a:close/>".repeat(MAX_PATH_COMMANDS),
            "has over 1024 path commands",
        ),
    ] {
        let xml = part_xml(&charted, SLIDE_1);
        let first = xml.find(find).unwrap();
        let edited = format!("{}{replace}{}", &xml[..first], &xml[first + find.len()..]);
        let document =
            SlidesDocument::open(with_part(&charted, SLIDE_1, edited.into_bytes())).unwrap();
        let chart = last(&document);
        assert_eq!(chart.kind, "chart", "{quoted}");
        let wedge = &chart.members[0];
        assert_eq!(wedge.name, "Wedge 1");
        assert_eq!(wedge.opaque_kind, Some(SlidesOpaqueKind::CustomGeometry));
        assert!(
            chart
                .warnings
                .iter()
                .any(|warning| warning.contains("'Wedge 1' is not drawn")
                    && warning.contains(quoted)),
            "{quoted}: {:?}",
            chart.warnings
        );
    }
}

/// An arc sweeping as many turns as the coordinate bound allows, either
/// way, draws as its last one to two turns: four half-turn arcs at most,
/// ending where the same arc short of its whole turns ends.
#[test]
fn an_arc_of_many_turns_draws_as_at_most_four_half_turns() {
    let charted = charted(share());
    let xml = part_xml(&charted, SLIDE_1);
    // Wedge 1's arc: 45% of a turn.
    let sweep = r#"swAng="9720000""#;
    let arcs = |sweep_value: i64| -> Vec<Vec<String>> {
        let edited = xml.replacen(sweep, &format!(r#"swAng="{sweep_value}""#), 1);
        let document =
            SlidesDocument::open(with_part(&charted, SLIDE_1, edited.into_bytes())).unwrap();
        let wedge = &last(&document).members[0];
        assert_eq!(wedge.name, "Wedge 1");
        let svg = wedge
            .path
            .as_ref()
            .unwrap_or_else(|| panic!("{sweep_value}: {:?}", last(&document).warnings))
            .svg(100.0, 100.0, Some("#000000"));
        let d = svg.split("d=\"").nth(1).unwrap().split('"').next().unwrap();
        d.split('A')
            .skip(1)
            .map(|arc| arc.split_whitespace().take(7).map(str::to_owned).collect())
            .collect()
    };
    let turn = 21_600_000;
    for many in [MAX_COORDINATE_EMU, -MAX_COORDINATE_EMU] {
        let drawn = arcs(many);
        assert_eq!(drawn.len(), 4, "{many}");
        // The same arc less its whole turns ends at the same point.
        let short = arcs(many % turn);
        assert_eq!(
            drawn.last().unwrap()[5..],
            short.last().unwrap()[5..],
            "{many}"
        );
    }
}

/// Number formats write axis labels as Excel would for the codes they
/// accept, a value that rounds to zero has no sign, and without a format
/// the axis takes thousands separators and its step's decimals.
#[test]
fn number_formats_and_axis_steps_write_value_labels() {
    let written = |code: Option<&str>, value: f64| {
        let mut chart = revenue();
        chart.number_format = code.map(str::to_owned);
        charts::check(&chart).unwrap().write(value, 2)
    };
    assert_eq!(written(Some("$#,##0.0"), 1234.56), "$1,234.6");
    assert_eq!(written(Some("$#,##0.0"), -1234.56), "-$1,234.6");
    assert_eq!(written(Some("0%"), 0.256), "26%");
    assert_eq!(written(Some("#,##0 kt"), 1_234_567.0), "1,234,567 kt");
    assert_eq!(written(Some("0.000"), -0.0001), "0.000");
    assert_eq!(written(Some("€0"), 12.5), "€12");
    assert_eq!(written(None, 1_234_567.891), "1,234,567.89");
    let labels = |chart: SlidesChartSpec| -> Vec<String> {
        last(&charted(chart))
            .members
            .iter()
            .filter(|member| member.name.starts_with("Value label"))
            .map(SlideShape::text)
            .collect()
    };
    let mut percent = spec(
        SlidesChartKind::Bar,
        &[("Margin", &[0.12, 0.31, 0.27])],
        &["A", "B", "C"],
    );
    assert_eq!(labels(percent.clone()), ["0.0", "0.1", "0.2", "0.3", "0.4"]);
    percent.number_format = Some("0%".into());
    assert_eq!(labels(percent), ["0%", "10%", "20%", "30%", "40%"]);
    let large = spec(
        SlidesChartKind::Column,
        &[("Revenue", &[1_200_000.0, 2_450_000.0])],
        &["FY24", "FY25"],
    );
    assert_eq!(
        labels(large),
        [
            "0",
            "500,000",
            "1,000,000",
            "1,500,000",
            "2,000,000",
            "2,500,000"
        ]
    );
}

/// Values closer to zero than the labels write, down to the smallest
/// subnormal `f64`, draw on an axis of the finest step the labels write,
/// whether inserted, updated, or read back from a deck's tag and redrawn:
/// the axis never takes a step of zero, which would never end.
#[test]
fn values_down_to_the_smallest_f64_draw_on_the_finest_axis_step() {
    let tiny = |kind, values: &[f64]| spec(kind, &[("Tiny", values)], &["A", "B"]);
    let value_labels = |document: &SlidesDocument| -> Vec<String> {
        last(document)
            .members
            .iter()
            .filter(|member| member.name.starts_with("Value label"))
            .map(SlideShape::text)
            .collect()
    };
    for (kind, values) in [
        (SlidesChartKind::Column, [5e-324, 0.0]),
        (SlidesChartKind::Bar, [-5e-324, 0.0]),
        (SlidesChartKind::Line, [5e-324, -5e-324]),
        (SlidesChartKind::Column, [1e-310, 3e-7]),
    ] {
        let chart = tiny(kind, &values);
        let inserted = charted(chart.clone());
        assert_eq!(last(&inserted).chart.as_ref(), Some(&chart));
        let labels = value_labels(&inserted);
        assert!(
            (2..=3).contains(&labels.len()) && labels.iter().any(|label| label == "0.000000"),
            "{values:?}: {labels:?}"
        );
        let base = charted(revenue());
        let (updated, receipt) = then(&base, vec![update(&base, chart.clone())]).unwrap();
        assert!(receipt.verification.passed, "{values:?}");
        assert_eq!(value_labels(&updated), labels, "{values:?}");
    }
    // A deck whose tag holds such values reads as a chart, and redrawing
    // it from that table (what restaging the Chart data popover does)
    // applies.
    let charted = charted(revenue());
    let chart = tiny(SlidesChartKind::Column, &[5e-324, -5e-324]);
    let tag = format!(
        r#"<p:tagLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:tag name="GLASSSLIDES_CHART_V1" val="{}"/></p:tagLst>"#,
        xml::escape(&charts::tag_value(&chart))
    );
    let document = SlidesDocument::open(with_part(&charted, TAGS, tag.into_bytes())).unwrap();
    assert_eq!(last(&document).chart.as_ref(), Some(&chart));
    let (redrawn, receipt) = then(&document, vec![update(&document, chart.clone())]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(last(&redrawn).chart.as_ref(), Some(&chart));
}

/// Search finds a chart's title, series and categories, read-only, on the
/// chart's anchor.
#[test]
fn search_finds_a_charts_series_and_categories() {
    let charted = charted(revenue());
    for query in ["fy25", "West", "revenue by"] {
        let hits: Vec<_> = charted
            .search(query, 10)
            .into_iter()
            .filter(|hit| hit.anchor == last(&charted).anchor)
            .collect();
        assert_eq!(hits.len(), 1, "{query}");
        assert_eq!(hits[0].source, SlidesSearchSource::RetainedText);
        assert!(!hits[0].editable);
    }
}

/// A chart whose tags part another object also names refuses an update,
/// which would change that object's data too. The part backs one chart:
/// the first group naming it reads as the chart, and a copy naming it
/// after that previews as a group, with a warning.
#[test]
fn a_chart_sharing_its_data_part_refuses_an_update() {
    let charted = charted(revenue());
    let xml = part_xml(&charted, SLIDE_1);
    let start = xml
        .find(r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="6" name="Chart 6"/>"#)
        .unwrap();
    let end = xml.rfind("</p:grpSp>").unwrap() + "</p:grpSp>".len();
    // A copy of the whole chart, its ids moved past the original's.
    let copy = regex_lite_ids(&xml[start..end], 1000);
    let shared = patched(
        charted.source_bytes(),
        &[(SLIDE_1, "</p:spTree>", &format!("{copy}</p:spTree>"))],
    );
    let document = SlidesDocument::open(shared).unwrap();
    let shapes = &document.descriptor().slides[0].shapes;
    let (original, copy) = (&shapes[shapes.len() - 2], last(&document));
    assert_eq!(
        (original.kind.as_str(), original.chart.as_ref()),
        ("chart", Some(&revenue()))
    );
    assert_eq!((copy.kind.as_str(), copy.chart.as_ref()), ("group", None));
    assert!(
        copy.warnings.iter().any(|warning| warning.contains(
            "holds GlassSlides chart data that is not read: another group already names its data part ppt/tags/tag1.xml"
        )),
        "{:?}",
        copy.warnings
    );
    refuses(
        document.source_bytes(),
        vec![SlidesOperation::UpdateChartData {
            anchor: original.anchor.clone(),
            chart: share(),
        }],
        "shares its chart data part ppt/tags/tag1.xml with another object",
    );
}

/// `xml` with every `id="N"` moved up by `offset`.
fn regex_lite_ids(xml: &str, offset: u64) -> String {
    let mut output = String::new();
    let mut rest = xml;
    while let Some(at) = rest.find(" id=\"") {
        let (head, tail) = rest.split_at(at + 5);
        let close = tail.find('"').unwrap();
        output.push_str(head);
        output.push_str(&(tail[..close].parse::<u64>().unwrap() + offset).to_string());
        rest = &tail[close..];
    }
    output.push_str(rest);
    output
}

/// A chart at every bound (12 series by 200 categories, labels of 100
/// four-byte characters, values of the widest magnitude) is written and
/// reads back, and its data part stays within `MAX_CHART_DATA_BYTES`.
#[test]
fn a_chart_at_every_bound_is_written_and_read_within_the_data_bound() {
    let label = "𝄞".repeat(MAX_CHART_LABEL_CHARS);
    let chart = SlidesChartSpec {
        kind: SlidesChartKind::Line,
        title: Some(label.clone()),
        categories: vec![label.clone(); MAX_CHART_POINTS],
        series: (0..MAX_CHART_SERIES)
            .map(|index| SlidesChartSeries {
                name: label.clone(),
                values: (0..MAX_CHART_POINTS)
                    .map(|point| -MAX_CHART_VALUE + (index * 1000 + point) as f64 * 0.123_456_789)
                    .collect(),
            })
            .collect(),
        number_format: Some("$#,##0.000000".into()),
    };
    let output = charted(chart.clone());
    assert_eq!(last(&output).chart.as_ref(), Some(&chart));
    let bytes = part_xml(&output, TAGS).len();
    assert!(bytes < MAX_CHART_DATA_BYTES, "{bytes}");
    // Its 213 labels of 100 characters, a line each, run past what search
    // keeps, so the cut is said.
    let chart = last(&output);
    assert_eq!(chart.retained_text.chars().count(), MAX_RETAINED_TEXT_CHARS);
    assert!(
        chart.warnings.iter().any(|warning| warning.starts_with(&format!(
            "Only the first {MAX_RETAINED_TEXT_CHARS} characters of the title, series names and categories of 'Chart 6'"
        ))),
        "{:?}",
        chart.warnings
    );
    assert!(!last(&charted(revenue()))
        .warnings
        .iter()
        .any(|warning| warning.contains("are searchable")));
}

/// The wire form a host or agent records replays to the same bytes.
#[test]
fn a_recorded_chart_insertion_replays_byte_identically() {
    let operation = insert(revenue());
    let wire = serde_json::to_value(&operation).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "op": "insert_chart", "part": SLIDE_1,
            "rect": {"x": 60.0, "y": 150.0, "width": 420.0, "height": 230.0, "rotation": 0.0},
            "chart": {
                "kind": "column", "title": "Revenue by region",
                "categories": ["North", "South", "East", "West"],
                "series": [
                    {"name": "FY24", "values": [120.0, 95.5, 143.0, 88.0]},
                    {"name": "FY25", "values": [131.0, 102.0, 150.0, -12.0]}
                ],
                "number_format": null
            }
        })
    );
    // Unknown fields in the table refuse, as in the operation.
    let mut stray = wire.clone();
    stray["chart"]["colour"] = serde_json::json!("red");
    assert!(serde_json::from_value::<SlidesOperation>(stray).is_err());
    let (first, _) = apply(REPORT, vec![operation]).unwrap();
    let (again, _) = apply(REPORT, vec![serde_json::from_value(wire).unwrap()]).unwrap();
    assert_eq!(first.source_bytes(), again.source_bytes());
}

/// Decks `insert_chart` wrote, for the independent LibreOffice probe
/// (`fixtures/slides/libreoffice_chart_probe.py`): each kind on report
/// slide 1, and a column chart on a created deck redrawn as a line chart
/// by `update_chart_data`. With `GLASSSLIDES_PREVIEW_OUTPUT` set, each deck
/// is written there with slide 1's preview as PNG (1280 pixels wide) and
/// its charts as GlassSlides reads them: each member's name, box and fill,
/// and where the probe samples its colour.
#[test]
fn chart_decks_export_for_the_libreoffice_probe() {
    let two = [
        ("FY24", &[120.0, 95.5, 143.0, 88.0][..]),
        ("FY25", &[131.0, 102.0, 150.0, 97.0][..]),
    ];
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Results".into(),
        bullets: Vec::new(),
        notes: Vec::new(),
    }])
    .unwrap();
    let part = created.descriptor().slides[0].part.clone();
    let rect = SlideRect {
        x: 72.0,
        y: 150.0,
        width: 576.0,
        height: 240.0,
        rotation: 0.0,
    };
    let (created, receipt) = then(
        &created,
        vec![SlidesOperation::InsertChart {
            part: part.clone(),
            rect,
            chart: revenue(),
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    let quarters = spec(SlidesChartKind::Line, &two, &["Q1", "Q2", "Q3", "Q4"]);
    let (created, receipt) = then(
        &created,
        vec![SlidesOperation::UpdateChartData {
            anchor: last(&created).anchor.clone(),
            chart: quarters,
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    let decks = [
        (
            "charts-bar.pptx",
            charted(spec(SlidesChartKind::Bar, &two, REGIONS)),
        ),
        ("charts-column.pptx", charted(revenue())),
        (
            "charts-line.pptx",
            charted(spec(SlidesChartKind::Line, &two, REGIONS)),
        ),
        ("charts-pie.pptx", charted(share())),
        ("charts-updated-created.pptx", created),
    ];
    for (name, document) in &decks {
        let chart = last(document);
        assert_eq!(chart.kind, "chart", "{name}");
        let members: Vec<_> = chart
            .members
            .iter()
            .map(|member| {
                let rect = member.rect.unwrap();
                serde_json::json!({
                    "name": member.name, "rect": rect, "fill": member.fill,
                    "geometry": member.geometry, "text": member.text(),
                    "sample": sample_point(chart, member),
                })
            })
            .collect();
        let exported = serde_json::json!([{
            "name": chart.name, "rect": chart.rect, "chart": chart.chart, "members": members,
        }]);
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(&path, document.source_bytes()).unwrap();
            std::fs::write(
                path.with_extension("charts.json"),
                serde_json::to_string_pretty(&exported).unwrap(),
            )
            .unwrap();
            std::fs::write(
                path.with_extension("png"),
                document.render_png(0, 1280).unwrap(),
            )
            .unwrap();
        }
    }
}

/// A point, in slide points, inside a bar, a key or a wedge where only
/// that member's colour shows, so two renders can be compared there;
/// `None` for labels, lines, gridlines and the axis line, which are too
/// thin or anti-aliased to sample.
fn sample_point(chart: &SlideShape, member: &SlideShape) -> Option<[f64; 2]> {
    let rect = member.rect?;
    let spec = chart.chart.as_ref()?;
    if member.name.starts_with("Bar ") || member.name.starts_with("Legend key") {
        (rect.width >= 4.0 && rect.height >= 4.0)
            .then_some([rect.x + rect.width / 2.0, rect.y + rect.height / 2.0])
    } else if let Some(index) = member.name.strip_prefix("Wedge ") {
        // Half way out along the wedge's middle angle.
        let index: usize = index.parse().ok()?;
        let values = &spec.series[0].values;
        let total: f64 = values.iter().sum();
        let before: f64 = values[..index - 1].iter().sum();
        let middle = (270.0 + 360.0 * (before + values[index - 1] / 2.0) / total).to_radians();
        let radius = rect.width / 2.0;
        Some([
            rect.x + radius + radius / 2.0 * middle.cos(),
            rect.y + radius + radius / 2.0 * middle.sin(),
        ])
    } else {
        None
    }
}
