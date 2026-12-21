use super::*;
use crate::opc_package::{preservation_report, save_patched, PartPatches};

const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
const REORDERED: &[u8] = include_bytes!("../../fixtures/slides/reordered.pptx");

fn transaction(document: &SlidesDocument, edits: Vec<SlidesOperation>) -> SlidesTransaction {
    SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Fixture reviewer".into()),
        edits,
    }
}

/// The descriptor a host sends on every open carries no image bytes. The
/// render of the slide that shows a picture embeds its preview, and an edit
/// session still counts the preview against its byte budget.
#[test]
fn image_previews_travel_only_in_renders_and_count_in_sessions() {
    use crate::glass_slides::session::{serialized_len, SessionDocument};
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let preview = document.descriptor.slides[0]
        .shapes
        .iter()
        .find_map(|shape| shape.image_data_url.clone())
        .expect("report.pptx slide 1 shows a picture");
    let json = serde_json::to_string(&document.descriptor).unwrap();
    assert!(!json.contains("data:image/"), "{json}");
    assert!(!json.contains("image_data_url") && !json.contains("background_images"));
    assert!(document.render(0).unwrap().svg.contains(&preview));
    assert!(!document.render(1).unwrap().svg.contains(&preview));
    assert_eq!(document.preview_bytes(), preview.len());
    assert_eq!(
        document.byte_len(),
        REPORT.len() + serialized_len(document.descriptor()) + preview.len()
    );
}

#[test]
fn images_after_the_eager_cache_budget_render_from_the_retained_package() {
    let mut document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let package = Package::open(REPORT, LIMITS).unwrap();
    let slide = &mut document.descriptor.slides[0];
    let rels = relationships(&package, &slide.part).unwrap();
    let root = xml::parse(package.xml(&slide.part).unwrap()).unwrap();
    let picture = root.first("pic").unwrap();
    let mut budget = ReadBudget::new();
    budget.image_bytes = 0;
    budget.image_pixels = 0;
    let mut warnings = Vec::new();
    let preview = read_image(
        &package,
        &slide.part,
        picture,
        &rels,
        &mut warnings,
        &mut budget,
    )
    .unwrap()
    .expect("a full cache must not make a supported image opaque");
    assert!(preview.data_url.is_none());
    assert!(
        warnings.is_empty(),
        "cache eviction is not a rendering limitation"
    );
    let shape = slide
        .shapes
        .iter_mut()
        .find(|shape| shape.kind == "image")
        .unwrap();
    let expected = shape.image_data_url.take().unwrap();
    let rendered = document.render(0).unwrap();
    assert!(rendered.svg.contains(&expected));
    assert!(!rendered
        .warnings
        .iter()
        .any(|warning| warning.contains("image preview budget")));
    assert_eq!(document.source_bytes(), REPORT);
}

#[test]
fn missing_glyphs_are_disclosed_in_render_warnings() {
    let document = SlidesDocument::create(&[SlidesCreateSlide {
        title: "日本語 العربية".into(),
        bullets: vec![],
        notes: vec![],
    }])
    .unwrap();
    let rendered = document.render(0).unwrap();
    assert!(rendered
        .text_fit
        .iter()
        .any(|fit| fit.status == SlideTextFitStatus::UnmeasuredGlyphs));
    assert!(rendered
        .warnings
        .iter()
        .any(|warning| warning.contains("glyphs missing")));
}

/// A render that references its faces is the inline render minus the faces:
/// filling its one empty style with each named face's rule, in order, gives
/// the inline SVG byte for byte. That is what lets a webview fetch each face
/// once instead of in every render.
#[test]
fn a_referenced_render_is_the_inline_render_without_its_faces() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    for index in 0..document.descriptor.slides.len() {
        let inline = document.render(index).unwrap();
        let referenced = document
            .render_with(index, SlideFaceEmbedding::Referenced)
            .unwrap();
        assert!(!inline.faces.is_empty());
        assert_eq!(referenced.faces, inline.faces);
        assert_eq!(referenced.text_fit, inline.text_fit);
        assert_eq!(referenced.warnings, inline.warnings);
        assert_eq!(referenced.svg.matches(SLIDE_FACE_SLOT).count(), 1);
        assert!(!referenced.svg.contains("@font-face"));
        let faces: String = referenced
            .faces
            .iter()
            .map(|face| slide_face_css(face).expect("a bundled face"))
            .collect();
        let filled =
            referenced
                .svg
                .replacen(SLIDE_FACE_SLOT, &format!("<style>{faces}</style>"), 1);
        assert_eq!(filled, inline.svg);
        // The faces are nearly all of an inline render's bytes.
        assert!(referenced.svg.len() * 20 < inline.svg.len());
    }
    assert_eq!(
        document.render(0).unwrap().faces,
        ["Carlito-Regular", "LiberationSans-Regular"]
    );
    assert!(slide_face_css("Carlito-Regular.ttf").is_none());
    assert!(slide_face_css("Inter-Regular")
        .unwrap()
        .starts_with("@font-face{font-family:'Inter';font-weight:400;font-style:normal;"));
}

#[test]
fn reads_real_office_template_layout_notes_images_and_tables() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    assert_eq!(document.descriptor.slides.len(), 2);
    assert!(document.descriptor.slides[0]
        .title
        .contains("actual source"));
    assert_eq!(
        document.descriptor.slides[0].notes,
        "Original speaker note & source context"
    );
    assert!(document.descriptor.slides[0].layout_part.is_some());
    assert!(document.descriptor.slides[0]
        .shapes
        .iter()
        .any(|shape| shape.image_data_url.is_some()));
    assert!(document.descriptor.slides[1]
        .shapes
        .iter()
        .any(|shape| shape.kind == "table"));
    // Its vbaProject.bin is an unreferenced marker, not a macro project.
    assert!(!document.descriptor.has_macros);
    assert!(!document.descriptor.capabilities.native_powerpoint_rendering);
    assert_eq!(document.source_bytes(), REPORT);
}

#[test]
fn presentation_relationship_order_is_the_authority_not_zip_names() {
    let document = SlidesDocument::open(REORDERED.to_vec()).unwrap();
    assert_eq!(document.descriptor.slides[0].title, "Table and link");
    assert_eq!(document.descriptor.slides[0].part, "ppt/slides/slide2.xml");
    let found = document.search("quarterly", 20);
    assert_eq!(found[0].slide_index, 1);
    assert_eq!(
        document.shape(&found[0].anchor).unwrap().text(),
        found[0].text
    );
}

/// Searching report.pptx finds slide 1's editable body, slide 2's linked
/// text box, which set_text cannot rewrite, and the cell of slide 2's table
/// that holds the match, which set_table_cell_text can. Each excerpt is the
/// line holding the match. Every hit's anchor resolves to its slide.
#[test]
fn search_finds_table_cells_on_their_frame_and_anchors_resolve() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let named = |slide: usize, name: &str| {
        document.descriptor.slides[slide]
            .shapes
            .iter()
            .find(|shape| shape.name == name)
            .unwrap()
            .anchor
            .clone()
    };
    let hit = |slide_index, anchor, text: &str, editable, source| SlidesSearchHit {
        slide_index,
        anchor,
        text: text.into(),
        editable,
        source,
        cell: None,
    };
    let body = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Revenue increased"))
        .unwrap()
        .anchor
        .clone();
    assert_eq!(
        document.search("  REVENUE ", 20),
        [
            hit(
                0,
                body,
                "Revenue increased 12%",
                true,
                SlidesSearchSource::ShapeText
            ),
            SlidesSearchHit {
                cell: Some(SlidesTableCellRef { row: 1, column: 0 }),
                ..hit(
                    1,
                    named(1, "Table 2"),
                    "Revenue",
                    true,
                    SlidesSearchSource::TableCell,
                )
            },
        ]
    );
    assert_eq!(
        document.search("link", 20),
        [
            hit(
                1,
                named(1, "Title 1"),
                "Table and link",
                true,
                SlidesSearchSource::ShapeText
            ),
            hit(
                1,
                named(1, "TextBox 3"),
                "Source link",
                false,
                SlidesSearchSource::ShapeText
            ),
        ]
    );
    for hit in document.search("e", usize::MAX) {
        assert_eq!(
            document.resolve_anchor(&hit.anchor).unwrap(),
            SlidesResolvedAnchor {
                slide_index: hit.slide_index,
                anchor: hit.anchor,
            }
        );
    }
    let table = named(1, "Table 2");
    for stale in [
        SlidesAnchor {
            shape_id: "99".into(),
            ..table.clone()
        },
        SlidesAnchor {
            part: "ppt/slides/slide9.xml".into(),
            ..table
        },
    ] {
        let error = document.resolve_anchor(&stale).unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::StaleAnchor, "{error:?}");
    }
    // Layout and master artwork sits on no one slide.
    let branded = SlidesDocument::open(patched_report(
        "ppt/slideMasters/slideMaster1.xml",
        |xml| {
            xml.replacen(
                "</p:spTree>",
                r#"<p:sp><p:nvSpPr><p:cNvPr id="90" name="Logo"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="100" cy="100"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:sp></p:spTree>"#,
                1,
            )
        },
    ))
    .unwrap();
    let artwork = branded
        .descriptor
        .artwork
        .values()
        .flatten()
        .next()
        .unwrap();
    let error = branded.resolve_anchor(&artwork.anchor).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    assert!(
        error.message.contains("layout or master artwork"),
        "{error:?}"
    );
}

#[test]
fn text_geometry_and_notes_share_verified_surgical_transaction_and_replay() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let shape = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Revenue increased"))
        .unwrap();
    let mut rect = shape.rect.unwrap();
    rect.x += 9.0;
    let edits = transaction(
        &document,
        vec![
            SlidesOperation::SetText {
                anchor: shape.anchor.clone(),
                text: "Updated revenue & margin\nSecond paragraph".into(),
            },
            SlidesOperation::SetGeometry {
                anchor: shape.anchor.clone(),
                rect,
            },
            SlidesOperation::SetNotes {
                part: document.descriptor.slides[0].part.clone(),
                text: "Verified note".into(),
            },
        ],
    );
    let (result, receipt) = document.apply(&edits).unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.before.len(), 1);
    assert_eq!(receipt.after.len(), 1);
    assert_eq!(
        result.shape(&shape.anchor).unwrap().text(),
        "Updated revenue & margin\nSecond paragraph"
    );
    assert_eq!(result.descriptor.slides[0].notes, "Verified note");
    assert_eq!(
        result.source_bytes(),
        document.apply(&edits).unwrap().0.source_bytes()
    );
    assert_eq!(document.source_bytes(), REPORT);
    let stale = result.apply(&edits).unwrap_err();
    assert_eq!(stale.kind, SlidesErrorKind::StaleRevision);
    assert!(stale.message.contains("stale"));
    let original = SlidesDocument::open(document.source_bytes().to_vec()).unwrap();
    assert_eq!(original.shape(&shape.anchor).unwrap().text(), shape.text());
}

#[test]
fn refusal_is_atomic_and_hyperlink_interior_is_retained() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let linked = document.descriptor.slides[1]
        .shapes
        .iter()
        .find(|shape| shape.text() == "Source link")
        .unwrap();
    assert!(!linked.editable_text);
    let title = &document.descriptor.slides[0].shapes[0];
    let edit = transaction(
        &document,
        vec![
            SlidesOperation::SetText {
                anchor: title.anchor.clone(),
                text: "Should not commit".into(),
            },
            SlidesOperation::SetText {
                anchor: linked.anchor.clone(),
                text: "Erase hyperlink".into(),
            },
        ],
    );
    assert!(document.apply(&edit).is_err());
    assert_eq!(document.source_bytes(), REPORT);
    let unknown = serde_json::json!({"op":"set_text","anchor":{"part":"x","shape_id":"2","shapeId":"3"},"text":"x"});
    assert!(serde_json::from_value::<SlidesOperation>(unknown).is_err());
}

#[test]
fn font_size_preserves_mixed_runs_fields_links_and_untouched_package_parts() {
    let part = "ppt/slides/slide2.xml";
    let package = Package::open(REPORT, LIMITS).unwrap();
    let original = package.xml(part).unwrap();
    let paragraph = r#"<a:p><a:pPr algn="ctr"><a:defRPr sz="1800" b="1"><a:latin typeface="Arial"/></a:defRPr></a:pPr><a:r><a:rPr i="1" sz="1200"><a:solidFill><a:srgbClr val="102030"/></a:solidFill><a:hlinkClick r:id="rId2"/></a:rPr><a:t>Source link</a:t></a:r><a:br/><a:fld id="{25A4A3C0-7B7C-4D4B-8090-B9E1A40023F5}" type="slidenum"><a:rPr b="1"/><a:t>2</a:t></a:fld><a:r><a:t xml:space="preserve"> tail</a:t></a:r><a:endParaRPr sz="1400" lang="en-US"/></a:p>"#;
    let source = original.replace(
        r#"<a:p><a:r><a:rPr><a:hlinkClick r:id="rId2"/></a:rPr><a:t>Source link</a:t></a:r></a:p>"#,
        paragraph,
    );
    assert_ne!(source, original);
    let bytes = save_patched(
        REPORT,
        &PartPatches::from([(part.into(), Some(source.into_bytes()))]),
    )
    .unwrap();
    let document = SlidesDocument::open(bytes).unwrap();
    let linked = document.descriptor.slides[1]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Source link"))
        .unwrap();
    assert!(
        !linked.editable_text,
        "text replacement must still refuse this rich object"
    );
    let edit = transaction(
        &document,
        vec![SlidesOperation::SetFontSize {
            anchor: linked.anchor.clone(),
            font_size: 32.25,
        }],
    );
    let (written, receipt) = document.apply(&edit).unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.preservation.parts_patched, vec![part]);
    let mut expected = linked.clone();
    for run in expected.paragraphs.iter_mut().flat_map(|p| &mut p.runs) {
        run.size = 32.25;
        run.size_source = SlideTextSizeSource::Run;
        run.line_height = 32.25 * DEFAULT_LINE_HEIGHT_FACTOR;
    }
    // The end mark carries its own size, which the edit rewrites.
    expected.paragraphs[0].end_size = 32.25;
    assert_eq!(written.shape(&linked.anchor).unwrap(), &expected);
    let output = Package::open(written.source_bytes(), LIMITS).unwrap();
    let xml = output.xml(part).unwrap();
    for retained in [
        r#"<a:hlinkClick r:id="rId2"/>"#,
        r#"id="{25A4A3C0-7B7C-4D4B-8090-B9E1A40023F5}" type="slidenum""#,
        r#"<a:t xml:space="preserve"> tail</a:t>"#,
        r#"<a:solidFill><a:srgbClr val="102030"/></a:solidFill>"#,
    ] {
        assert!(xml.contains(retained), "lost retained content: {retained}");
    }
    assert_drawing_namespaces(
        xml,
        &["p", "r", "rPr", "defRPr", "fld", "t", "br", "endParaRPr"],
    );
    assert_eq!(
        written.source_bytes(),
        document.apply(&edit).unwrap().0.source_bytes()
    );
    assert_eq!(
        written.apply(&edit).unwrap_err().kind,
        SlidesErrorKind::StaleRevision
    );
    let repeated = transaction(&written, edit.edits.clone());
    let (unchanged, receipt) = written.apply(&repeated).unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), written.source_bytes());
}

#[test]
fn font_size_refuses_invalid_values_and_opaque_objects_atomically() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let title = &document.descriptor.slides[0].shapes[0];
    for font_size in [f64::NAN, f64::INFINITY, 0.0, -1.0, 400.01, 12.001] {
        let edit = transaction(
            &document,
            vec![
                SlidesOperation::SetText {
                    anchor: title.anchor.clone(),
                    text: "Must not commit".into(),
                },
                SlidesOperation::SetFontSize {
                    anchor: title.anchor.clone(),
                    font_size,
                },
            ],
        );
        assert_eq!(
            document.apply(&edit).unwrap_err().kind,
            SlidesErrorKind::RefusedEdit
        );
        assert_eq!(document.source_bytes(), REPORT);
    }
    // A table is no text object either.
    let opaque = document.descriptor.slides[1]
        .shapes
        .iter()
        .find(|shape| shape.kind == "table")
        .unwrap();
    assert_eq!(
        document
            .apply(&transaction(
                &document,
                vec![SlidesOperation::SetFontSize {
                    anchor: opaque.anchor.clone(),
                    font_size: 24.0
                }]
            ))
            .unwrap_err()
            .kind,
        SlidesErrorKind::RefusedEdit
    );
}

#[test]
fn delete_and_layout_binding_preserve_package_inventory() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let shape = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.name.starts_with("Rounded"))
        .unwrap();
    let (result, receipt) = document
        .apply(&transaction(
            &document,
            vec![
                SlidesOperation::DeleteShape {
                    anchor: shape.anchor.clone(),
                },
                SlidesOperation::SetLayout {
                    part: document.descriptor.slides[0].part.clone(),
                    layout_part: "ppt/slideLayouts/slideLayout6.xml".into(),
                },
            ],
        ))
        .unwrap();
    assert!(result.shape(&shape.anchor).is_err());
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(result.descriptor.part_count, document.descriptor.part_count);
}

#[test]
fn rendering_uses_source_content_and_reports_measured_overflow() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let render = document.render(0).unwrap();
    assert!(render.svg.contains("Quarterly results"));
    assert!(render.svg.contains("@font-face"));
    assert!(render.svg.contains("data:font/ttf;base64,"));
    assert!(!render.svg.contains("FY27 revenue bridge"));
    assert_eq!(render.svg, document.render(0).unwrap().svg);
    let shape = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Revenue increased"))
        .unwrap();
    let (result, _) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetText {
                anchor: shape.anchor.clone(),
                text: "long text ".repeat(300),
            }],
        ))
        .unwrap();
    assert!(result
        .render(0)
        .unwrap()
        .text_fit
        .iter()
        .any(|fit| fit.status == SlideTextFitStatus::Overflow));
}

#[test]
fn malformed_xml_and_duplicate_shape_ids_fail_closed() {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let source = package.xml("ppt/slides/slide1.xml").unwrap();
    let mut patches = PartPatches::new();
    patches.insert(
        "ppt/slides/slide1.xml".into(),
        Some(source.as_bytes()[..source.len() - 10].to_vec()),
    );
    assert!(SlidesDocument::open(save_patched(REPORT, &patches).unwrap()).is_err());
    patches.insert(
        "ppt/slides/slide1.xml".into(),
        Some(source.replace("id=\"3\"", "id=\"2\"").into_bytes()),
    );
    assert!(SlidesDocument::open(save_patched(REPORT, &patches).unwrap()).is_err());
}

#[test]
fn malicious_text_cannot_create_svg_markup_or_external_resource() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let shape = &document.descriptor.slides[0].shapes[0];
    let (result, _) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetText {
                anchor: shape.anchor.clone(),
                text: "<script>alert(1)</script><image href=\"https://attacker.invalid\"/>".into(),
            }],
        ))
        .unwrap();
    let svg = result.render(0).unwrap().svg;
    assert!(!svg.contains("<script>"));
    assert!(!svg.contains("href=\"https://"));
    assert!(svg.contains("&lt;script&gt;"));
}

#[test]
fn source_part_boundaries_are_measured_not_assumed() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let shape = &document.descriptor.slides[0].shapes[0];
    let (result, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetText {
                anchor: shape.anchor.clone(),
                text: "Changed".into(),
            }],
        ))
        .unwrap();
    let mut patches = PartPatches::new();
    let package = Package::open(result.source_bytes(), LIMITS).unwrap();
    patches.insert(
        shape.anchor.part.clone(),
        package.part(&shape.anchor.part).map(<[u8]>::to_vec),
    );
    let measured = preservation_report(REPORT, result.source_bytes(), &patches).unwrap();
    assert!(measured.untouched_parts_byte_identical);
    assert_eq!(measured.parts_copied, receipt.preservation.parts_copied);
}

#[test]
fn creation_has_real_layouts_notes_and_reopens_through_the_same_core() {
    let specs = vec![
        SlidesCreateSlide {
            title: "Created source".into(),
            bullets: vec!["First point".into(), "Second point".into()],
            notes: vec!["Private speaker note".into()],
        },
        SlidesCreateSlide {
            title: "Second".into(),
            bullets: vec![],
            notes: vec![],
        },
    ];
    let document = SlidesDocument::create(&specs).unwrap();
    assert_eq!(document.descriptor.slides.len(), 2);
    assert_eq!(document.descriptor.slides[0].notes, "Private speaker note");
    assert!(document.descriptor.slides[0].layout_part.is_some());
    assert!(document.descriptor.slides[0]
        .shapes
        .iter()
        .all(|shape| shape.rect.is_some()));
    assert!(!document
        .render(0)
        .unwrap()
        .svg
        .contains("Private speaker note"));
    assert_eq!(
        document.source_bytes(),
        SlidesDocument::create(&specs).unwrap().source_bytes()
    );
}

/// An integer EMU attribute; geometry locks compare exact EMU, not points.
fn emu_attr(node: &Element, key: &str) -> i64 {
    node.attr(key).unwrap().parse().unwrap()
}

/// Slide-master and slide-layout placeholders whose own transform leaves the
/// slide, as `part#shape-id`. A layout placeholder without a transform
/// inherits the master's, which is checked directly.
fn off_slide_master_placeholders(bytes: &[u8]) -> Vec<String> {
    let package = Package::open(bytes, LIMITS).unwrap();
    let presentation = xml::parse(package.xml("ppt/presentation.xml").unwrap()).unwrap();
    let size = presentation.first("sldSz").unwrap();
    let (width, height) = (emu_attr(size, "cx"), emu_attr(size, "cy"));
    let mut outside = Vec::new();
    for part in package.part_names().filter(|name| {
        (name.starts_with("ppt/slideMasters/") || name.starts_with("ppt/slideLayouts/"))
            && name.ends_with(".xml")
    }) {
        let root = xml::parse(package.xml(part).unwrap()).unwrap();
        for shape in root
            .descendants("sp")
            .filter(|shape| shape.first("ph").is_some())
        {
            let Some(transform) = shape.child("spPr").and_then(|spec| spec.child("xfrm")) else {
                continue;
            };
            let offset = transform.child("off").unwrap();
            let extent = transform.child("ext").unwrap();
            let (x, y) = (emu_attr(offset, "x"), emu_attr(offset, "y"));
            if x < 0
                || y < 0
                || x + emu_attr(extent, "cx") > width
                || y + emu_attr(extent, "cy") > height
            {
                let id = shape.first("cNvPr").and_then(|node| node.attr("id"));
                outside.push(format!("{part}#{}", id.unwrap_or("?")));
            }
        }
    }
    outside
}

#[test]
fn creation_template_master_and_layout_placeholders_lie_inside_the_slide() {
    // Any slide that inherits a master or layout placeholder (a new slide, a
    // reset placeholder, a layout change) must land on the 16:9 slide.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Inside the slide".into(),
        bullets: vec![],
        notes: vec![],
    }])
    .unwrap();
    for (name, deck) in [
        ("creation template", create::TEMPLATE),
        ("created deck", created.source_bytes()),
    ] {
        assert_eq!(
            off_slide_master_placeholders(deck),
            Vec::<String>::new(),
            "{name}: regenerate assets/template.pptx through fixtures/slides/normalize_template.py"
        );
    }
    let package = Package::open(create::TEMPLATE, LIMITS).unwrap();
    let presentation = xml::parse(package.xml("ppt/presentation.xml").unwrap()).unwrap();
    let size = presentation.first("sldSz").unwrap();
    assert_eq!(size.attr("type"), Some("screen16x9"));
    // The notes page shows the slide at the slide's own aspect ratio.
    let notes = xml::parse(package.xml("ppt/notesMasters/notesMaster1.xml").unwrap()).unwrap();
    let image = notes
        .descendants("sp")
        .find(|shape| shape.first("ph").and_then(|ph| ph.attr("type")) == Some("sldImg"))
        .unwrap();
    let extent = image
        .first("xfrm")
        .and_then(|xfrm| xfrm.child("ext"))
        .unwrap();
    assert_eq!(
        emu_attr(extent, "cx") * emu_attr(size, "cy"),
        emu_attr(extent, "cy") * emu_attr(size, "cx"),
        "notes slide image must match the slide's aspect ratio"
    );
    // report.pptx and reordered.pptx model an imported python-pptx deck that
    // was resized to 16:9 without rescaling its 4:3 master (see
    // fixtures/slides/README.md). They keep that master on purpose, as the
    // input for inherited off-slide geometry.
    for (name, deck) in [("report.pptx", REPORT), ("reordered.pptx", REORDERED)] {
        assert!(
            off_slide_master_placeholders(deck)
                .iter()
                .any(|shape| shape.starts_with("ppt/slideMasters/")),
            "{name} no longer models an imported deck with a 4:3 master; update fixtures/slides/README.md"
        );
    }
}

/// Namespace-aware verification is independent of the core's local-name
/// inventory, so an unbound/wrong prefix cannot masquerade as a valid edit.
pub(super) fn assert_drawing_namespaces(xml: &str, names: &[&str]) {
    use quick_xml::{events::Event, name::ResolveResult, NsReader};
    let mut reader = NsReader::from_str(xml);
    loop {
        let (namespace, event) = reader.read_resolved_event().unwrap();
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let local = tag.local_name();
                let local = std::str::from_utf8(local.as_ref()).unwrap();
                if names.contains(&local) {
                    assert!(
                        matches!(namespace, ResolveResult::Bound(namespace) if namespace.as_ref() == b"http://schemas.openxmlformats.org/drawingml/2006/main"),
                        "{local} must remain DrawingML"
                    );
                } else {
                    assert!(
                        !matches!(namespace, ResolveResult::Unknown(_)),
                        "output contains an unbound prefix"
                    );
                }
            }
            Event::Eof => break,
            _ => (),
        }
    }
}

#[test]
fn slides_text_edits_preserve_default_and_paragraph_local_namespaces() {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let source = package.xml("ppt/slides/slide1.xml").unwrap();
    let uri = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let variants = [
        source
            .replace(&format!("xmlns:a=\"{uri}\""), &format!("xmlns=\"{uri}\""))
            .replace("<a:", "<")
            .replace("</a:", "</"),
        source
            .replace("<a:p>", &format!("<q:p xmlns:q=\"{uri}\">"))
            .replace("</a:p>", "</q:p>"),
    ];
    for source in variants {
        assert_drawing_namespaces(&source, &["p", "r", "t"]);
        let patches =
            PartPatches::from([("ppt/slides/slide1.xml".into(), Some(source.into_bytes()))]);
        let document = SlidesDocument::open(save_patched(REPORT, &patches).unwrap()).unwrap();
        let anchor = document.descriptor.slides[0].shapes[0].anchor.clone();
        let (written, receipt) = document
            .apply(&transaction(
                &document,
                vec![SlidesOperation::SetText {
                    anchor: anchor.clone(),
                    text: "Namespace-safe text\nSecond paragraph".into(),
                }],
            ))
            .unwrap();
        assert!(receipt.verification.passed);
        assert_eq!(
            written.shape(&anchor).unwrap().text(),
            "Namespace-safe text\nSecond paragraph"
        );
        let output = Package::open(written.source_bytes(), LIMITS).unwrap();
        assert_drawing_namespaces(output.xml(&anchor.part).unwrap(), &["p", "r", "t"]);
        let (resized, receipt) = written
            .apply(&transaction(
                &written,
                vec![SlidesOperation::SetFontSize {
                    anchor: anchor.clone(),
                    font_size: 28.0,
                }],
            ))
            .unwrap();
        assert!(receipt.verification.passed);
        let output = Package::open(resized.source_bytes(), LIMITS).unwrap();
        assert_drawing_namespaces(output.xml(&anchor.part).unwrap(), &["p", "r", "rPr", "t"]);
    }
}

#[test]
fn slides_graphic_frame_geometry_keeps_drawingml_children() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let slide = &document.descriptor.slides[1];
    let package = Package::open(REPORT, LIMITS).unwrap();
    let root = xml::parse(package.xml(&slide.part).unwrap()).unwrap();
    let frame = root.first("graphicFrame").unwrap();
    let id = frame.first("cNvPr").unwrap().attr("id").unwrap();
    let shape = slide
        .shapes
        .iter()
        .find(|shape| shape.anchor.shape_id == id)
        .unwrap();
    let mut rect = shape.rect.unwrap();
    rect.x += 5.0;
    let (written, receipt) = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetGeometry {
                anchor: shape.anchor.clone(),
                rect,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    let package = Package::open(written.source_bytes(), LIMITS).unwrap();
    assert_drawing_namespaces(package.xml(&slide.part).unwrap(), &["off", "ext"]);
}

#[test]
fn real_corpus_png_has_bounded_dimensions_and_measured_preview() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let png = document.render_png(0, 1280).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1280);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 720);
    let raster = image::load_from_memory(&png).unwrap().into_rgb8();
    let picture = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.image_data_url.is_some())
        .unwrap();
    let rect = picture.rect.unwrap();
    let x = ((rect.x + rect.width / 2.0) * 1280.0 / document.descriptor.width) as u32;
    let y = ((rect.y + rect.height / 2.0) * 720.0 / document.descriptor.height) as u32;
    assert_eq!(
        raster.get_pixel(x, y).0,
        [220, 50, 70],
        "agent PNG must include the embedded source image"
    );
    if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(std::path::Path::new(&directory).join("report.png"), png).unwrap();
        let created = SlidesDocument::create(&[SlidesCreateSlide {
            title: "GlassSlides creation".into(),
            bullets: vec![
                "One retained package engine".into(),
                "Real notes, layout and theme parts".into(),
            ],
            notes: vec!["Review in PowerPoint before delivery.".into()],
        }])
        .unwrap();
        std::fs::write(
            std::path::Path::new(&directory).join("created.png"),
            created.render_png(0, 1280).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn oversized_embedded_image_is_preserved_without_preview_decode() {
    let original = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let media_part = original.descriptor.slides[0]
        .shapes
        .iter()
        .find_map(|shape| shape.media_part.clone())
        .unwrap();
    let image = image::DynamicImage::ImageRgb8(image::ImageBuffer::from_pixel(
        RESOURCE_LIMITS.max_image_preview_edge_pixels + 1,
        1,
        image::Rgb([220, 50, 70]),
    ));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let image_bytes = png.into_inner();
    let mut patches = PartPatches::new();
    patches.insert(media_part.clone(), Some(image_bytes.clone()));
    let bytes = save_patched(REPORT, &patches).unwrap();
    let document = SlidesDocument::open(bytes.clone()).unwrap();
    let picture = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.media_part.as_deref() == Some(&media_part))
        .unwrap();
    assert!(picture.image_data_url.is_none());
    let edge = RESOURCE_LIMITS.max_image_preview_edge_pixels;
    assert!(
        picture
            .warnings
            .iter()
            .any(|warning| warning.contains(&format!("{edge}px edge"))),
        "{:?}",
        picture.warnings
    );
    assert_eq!(
        Package::open(&bytes, LIMITS)
            .unwrap()
            .part(&media_part)
            .unwrap(),
        image_bytes
    );
}

/// `apply_text_parts` is this module's SECOND write path — the one the agent's
/// `replacements` flow uses — and it had no test at all. These pin its
/// interface contract so the planned fold into `SlidesOperation::ReplaceText`
/// is a refactor with a safety net rather than a rewrite of untested code.
#[test]
fn text_part_replacement_only_accepts_existing_slide_parts() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let real_part = document.descriptor.slides[0].part.clone();
    let package = Package::open(REPORT, LIMITS).unwrap();
    let xml = package.xml(&real_part).unwrap();

    // A part that is not a slide is refused before anything is written.
    let mut foreign = BTreeMap::new();
    foreign.insert("ppt/presentation.xml".to_string(), xml.as_bytes().to_vec());
    let error = document.apply_text_parts(foreign).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::RefusedEdit);
    assert!(
        error.message.contains("only an existing slide part"),
        "unexpected refusal: {error}"
    );

    // The notes part is real but is not a slide part either.
    if let Some(notes) = document.descriptor.slides[0].notes_part.clone() {
        let mut notes_patch = BTreeMap::new();
        notes_patch.insert(notes, xml.as_bytes().to_vec());
        assert!(document.apply_text_parts(notes_patch).is_err());
    }
}

/// The argument is treated as the definition of what CHANGED, not as a set of
/// candidates: a part handed over unmodified is still patched, re-deflated,
/// A patch set that changes nothing is not a deliverable: the
/// compatibility adapter reports `passed: false` instead of blessing an
/// unchanged copy, so hosts never write a version for a no-op.
#[test]
fn text_part_replacement_refuses_unchanged_patch_set() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let part = document.descriptor.slides[0].part.clone();
    let package = Package::open(REPORT, LIMITS).unwrap();
    let unchanged = package.xml(&part).unwrap();

    let mut parts = BTreeMap::new();
    parts.insert(part.clone(), unchanged.as_bytes().to_vec());
    let (result, receipt) = document
        .apply_text_parts(parts)
        .expect("an unchanged patch still reopens cleanly");

    // Byte preservation is VERIFIED, not assumed: the call refuses outright if
    // an untouched part moved, which is why this path cannot silently ship a
    // broken package.
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert!(
        !receipt.verification.passed,
        "a patch set that changes nothing must not verify"
    );
    assert!(
        receipt
            .verification
            .checks
            .iter()
            .any(|check| check.contains("changed nothing")),
        "the refusal must say why: {:?}",
        receipt.verification.checks
    );
    // The receipt scopes before/after to the patched parts only.
    assert_eq!(receipt.before.len(), 1);
    assert_eq!(receipt.after.len(), 1);
    assert_eq!(
        result.descriptor.slides.len(),
        document.descriptor.slides.len(),
        "a text patch must not change the slide inventory"
    );
}

/// An empty patch set verifies false as well: there is nothing to deliver.
#[test]
fn text_part_replacement_refuses_empty_patch_set() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (_result, receipt) = document
        .apply_text_parts(BTreeMap::new())
        .expect("an empty patch set still reopens cleanly");
    assert!(
        !receipt.verification.passed,
        "an empty patch set must not verify"
    );
}

/// A patch that turns a retained chart into an OLE object leaves `kind` at
/// `retained_opaque` but changes `opaque_kind`: verification refuses it.
/// The deck starts with slide 2's table relabelled as a chart, because a
/// table that reads has kind `table`, and a kind change alone would refuse.
#[test]
fn text_part_replacement_refuses_a_changed_opaque_kind() {
    const TABLE_URI: &str = r#"uri="http://schemas.openxmlformats.org/drawingml/2006/table""#;
    const CHART_URI: &str = r#"uri="http://schemas.openxmlformats.org/drawingml/2006/chart""#;
    const OLE_URI: &str = r#"uri="http://schemas.openxmlformats.org/presentationml/2006/ole""#;
    let part = SlidesDocument::open(REPORT.to_vec())
        .unwrap()
        .descriptor
        .slides[1]
        .part
        .clone();
    let bytes = patched_report(&part, |xml| xml.replace(TABLE_URI, CHART_URI));
    let document = SlidesDocument::open(bytes.clone()).unwrap();
    let chart = |document: &SlidesDocument| {
        document.descriptor.slides[1]
            .shapes
            .iter()
            .find(|shape| shape.opaque_kind == Some(SlidesOpaqueKind::Chart))
            .map(|shape| shape.kind.clone())
    };
    assert_eq!(chart(&document).as_deref(), Some("retained_opaque"));
    let package = Package::open(&bytes, LIMITS).unwrap();
    let source = package.xml(&part).unwrap();
    let ole = source.replace(CHART_URI, OLE_URI);
    assert_ne!(ole, source);
    let error = document
        .apply_text_parts(BTreeMap::from([(part, ole.into_bytes())]))
        .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::VerificationFailed, "{error:?}");
    assert!(
        error.message.contains("non-text object structure"),
        "{error:?}"
    );
}

#[test]
fn typed_error_kinds_have_stable_wire_names_and_session_codes() {
    use crate::opc_package::session::{EditSessionError, EditSessionErrorCode};
    use crate::opc_package::OpcErrorKind;
    // (kind, wire name, session code)
    let cases = [
        (
            SlidesErrorKind::Opc(OpcErrorKind::TooManyParts),
            "opc",
            EditSessionErrorCode::InvalidDocument,
        ),
        (
            SlidesErrorKind::Malformed,
            "malformed",
            EditSessionErrorCode::InvalidDocument,
        ),
        (
            SlidesErrorKind::LimitExceeded,
            "limit_exceeded",
            EditSessionErrorCode::ResourceLimit,
        ),
        (
            SlidesErrorKind::StaleAnchor,
            "stale_anchor",
            EditSessionErrorCode::EditRefused,
        ),
        (
            SlidesErrorKind::StaleRevision,
            "stale_revision",
            EditSessionErrorCode::StaleRevision,
        ),
        (
            SlidesErrorKind::RefusedEdit,
            "refused_edit",
            EditSessionErrorCode::EditRefused,
        ),
        (
            SlidesErrorKind::VerificationFailed,
            "verification_failed",
            EditSessionErrorCode::VerificationFailed,
        ),
    ];
    for (kind, wire, code) in cases {
        let error = SlidesError::new(kind, "probe");
        let value = serde_json::to_value(&error).unwrap();
        if wire == "opc" {
            assert_eq!(
                value["kind"]["opc"].as_str().unwrap(),
                "too_many_parts",
                "opc inner kind drift"
            );
        } else {
            assert_eq!(value["kind"].as_str().unwrap(), wire, "wire name drift");
        }
        let session_error = EditSessionError::from(error);
        assert_eq!(session_error.code, code, "session code drift for {wire}");
        // Hosts that only need prose keep the identical message.
        assert_eq!(
            String::from(SlidesError::new(SlidesErrorKind::Malformed, "probe")),
            "probe"
        );
    }
}

#[test]
fn stale_anchor_malformed_and_opc_failures_keep_their_kinds() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let mut anchor = document.descriptor.slides[0].shapes[0].anchor.clone();
    anchor.shape_id = "no-such-shape".into();
    let error = document
        .apply(&transaction(
            &document,
            vec![SlidesOperation::SetText {
                anchor,
                text: "nowhere".into(),
            }],
        ))
        .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    // The refusal names the slide's real objects, so the next call can copy one.
    assert!(
        error
            .message
            .contains(r#"No object with shape_id "no-such-shape" on ppt/slides/slide1.xml"#),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(r#"2 ("Title 1")"#),
        "{}",
        error.message
    );

    let malformed = SlidesDocument::open(b"not a zip at all".to_vec()).unwrap_err();
    assert!(matches!(
        malformed.kind,
        SlidesErrorKind::Opc(_) | SlidesErrorKind::Malformed
    ));

    // A zip that is not a presentation: package-level failure keeps its OPC kind.
    let mut zip = Vec::new();
    {
        use std::io::Write as _;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut zip));
        writer
            .start_file(
                "[Content_Types].xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"<Types/>").unwrap();
        writer.finish().unwrap();
    }
    let error = SlidesDocument::open(zip).unwrap_err();
    assert!(matches!(error.kind, SlidesErrorKind::Opc(_)), "{error:?}");
}

// ---------------------------------------------------------------------------
// Resource limits: every enforced bound is named once in `limits.rs`, exposed
// through `descriptor.limits`, and quoted by the refusal that enforces it.

const DRAWING_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PRESENTATION_NS: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";

/// A slide part whose shape tree holds `tree`.
pub(super) fn slide_xml(tree: &str) -> String {
    format!(
        r#"<p:sld xmlns:a="{DRAWING_NS}" xmlns:p="{PRESENTATION_NS}"><p:cSld><p:spTree>{tree}</p:spTree></p:cSld></p:sld>"#
    )
}

/// `count` shapes with unique ids, each holding `text` (none when empty).
fn shapes(count: usize, text: &str) -> String {
    let body = if text.is_empty() {
        String::new()
    } else {
        format!("<p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody>")
    };
    (0..count)
        .map(|id| {
            format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="S"/></p:nvSpPr>{body}</p:sp>"#)
        })
        .collect()
}

/// REPORT with its slide list replaced by one relationship-free part per
/// entry of `slides`.
pub(super) fn deck_with_slides(slides: &[String]) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let ids: String = (0..slides.len())
        .map(|index| format!(r#"<p:sldId id="{}" r:id="gsLimit{index}"/>"#, 256 + index))
        .collect();
    let presentation = package.xml("ppt/presentation.xml").unwrap().replace(
        r#"<p:sldId id="256" r:id="rId7"/><p:sldId id="257" r:id="rId9"/>"#,
        &ids,
    );
    let relationships: String = (0..slides.len())
        .map(|index| format!(r#"<Relationship Id="gsLimit{index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/limit{index}.xml"/>"#))
        .collect();
    let rels = package
        .xml("ppt/_rels/presentation.xml.rels")
        .unwrap()
        .replace(
            "</Relationships>",
            &format!("{relationships}</Relationships>"),
        );
    let mut patches = PartPatches::from([
        (
            "ppt/presentation.xml".into(),
            Some(presentation.into_bytes()),
        ),
        (
            "ppt/_rels/presentation.xml.rels".into(),
            Some(rels.into_bytes()),
        ),
    ]);
    for (index, slide) in slides.iter().enumerate() {
        patches.insert(
            format!("ppt/slides/limit{index}.xml"),
            Some(slide.clone().into_bytes()),
        );
    }
    save_patched(REPORT, &patches).unwrap()
}

/// REPORT with one part's XML rewritten.
fn patched_report(part: &str, rewrite: impl Fn(&str) -> String) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let source = package.xml(part).unwrap();
    let rewritten = rewrite(source);
    assert_ne!(rewritten, source, "the patch must change {part}");
    save_patched(
        REPORT,
        &PartPatches::from([(part.into(), Some(rewritten.into_bytes()))]),
    )
    .unwrap()
}

/// Opening refuses, and the message quotes the bound.
fn assert_open_refused(bytes: Vec<u8>, quoted: impl std::fmt::Display) {
    let error = SlidesDocument::open(bytes).unwrap_err();
    assert!(
        error.message.contains(&quoted.to_string()),
        "refusal must quote {quoted}: {error:?}"
    );
}

fn assert_refused(result: Result<(SlidesDocument, SlidesEditReceipt), SlidesError>, quoted: &str) {
    let error = result.unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::RefusedEdit, "{error:?}");
    assert!(
        error.message.contains(quoted),
        "refusal must quote {quoted}: {error:?}"
    );
}

#[test]
fn descriptor_limits_equal_the_constants_the_engine_enforces() {
    for document in [
        SlidesDocument::open(REPORT.to_vec()).unwrap(),
        SlidesDocument::create(&[SlidesCreateSlide {
            title: "Limits".into(),
            bullets: vec![],
            notes: vec![],
        }])
        .unwrap(),
    ] {
        assert_eq!(document.descriptor.limits, RESOURCE_LIMITS);
    }
    // glass-opc enforces the package bounds from `LIMITS`.
    assert_eq!(LIMITS.max_source_bytes, RESOURCE_LIMITS.max_source_bytes);
    assert_eq!(LIMITS.max_parts, RESOURCE_LIMITS.max_parts);
    assert_eq!(LIMITS.max_part_bytes, RESOURCE_LIMITS.max_part_bytes);
    assert_eq!(
        LIMITS.max_expanded_bytes,
        RESOURCE_LIMITS.max_expanded_bytes
    );

    // Every constant in limits.rs is a field named after it, and each field
    // is built from the constant of its own name.
    let source = include_str!("limits.rs");
    let constants: BTreeSet<String> = numeric_constants(&code_only(source))
        .into_iter()
        .filter(|name| name != "MIB")
        .map(|name| name.to_lowercase())
        .collect();
    let value = serde_json::to_value(RESOURCE_LIMITS).unwrap();
    let fields: BTreeSet<String> = value.as_object().unwrap().keys().cloned().collect();
    assert_eq!(constants, fields);
    let literal = source.split("pub const RESOURCE_LIMITS").nth(1).unwrap();
    for field in &fields {
        assert!(
            literal.contains(&format!("    {field}: {},", field.to_uppercase())),
            "RESOURCE_LIMITS.{field} must be built from {}",
            field.to_uppercase()
        );
    }
}

/// Non-test core sources with strings, character literals and comments
/// blanked out, so only code remains.
fn code_only(source: &str) -> String {
    // include_str! preserves checkout line endings, including Windows CRLF.
    let source = source.replace("\r\n", "\n");
    let source = source.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
    let chars: Vec<char> = source.chars().collect();
    let mut code = String::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if ch == '/' && next == Some('/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
        } else if ch == '"' {
            index += 1;
            while index < chars.len() && chars[index] != '"' {
                index += if chars[index] == '\\' { 2 } else { 1 };
            }
            index += 1;
            code.push_str("\"\"");
        } else if ch == '\'' && next == Some('\\') {
            index += 2;
            while chars[index] != '\'' {
                index += 1;
            }
            index += 1;
            code.push_str("' '");
        } else if ch == '\'' && chars.get(index + 2) == Some(&'\'') {
            index += 3;
            code.push_str("' '");
        } else {
            code.push(ch);
            index += 1;
        }
    }
    code
}

#[test]
fn source_scan_excludes_test_modules_with_either_line_ending() {
    let source = "fn production() { values.truncate(64); }\n#[cfg(test)]\nmod tests {\nfn fixture() { values.truncate(32); }\n}";
    for source in [source.to_owned(), source.replace('\n', "\r\n")] {
        let code = code_only(&source);
        assert!(code.contains("truncate(64)"));
        assert!(!code.contains("truncate(32)"));
        assert_eq!(bare_bounds("probe", &code).len(), 1);
    }
}

/// Names of the numeric `const` and `static` items a source declares.
fn numeric_constants(code: &str) -> BTreeSet<String> {
    const NUMERIC: [&str; 14] = [
        "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64",
    ];
    ["const ", "static "]
        .iter()
        .flat_map(|keyword| code.split(keyword).skip(1))
        .filter_map(|declaration| {
            let (name, rest) = declaration.split_once(':')?;
            let name = name.trim();
            let kind = rest
                .trim_start()
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .next()?;
            let identifier = !name.is_empty()
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
            (identifier && NUMERIC.contains(&kind)).then(|| name.to_owned())
        })
        .collect()
}

/// Numeric literals above 1 that a comparison, range, `min`, `max`, `take`,
/// `truncate` or `clamp` uses, as `file: snippet`.
fn bare_bounds(file: &str, code: &str) -> Vec<String> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let starts_number = bytes[index].is_ascii_digit()
            && (index == 0
                || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_'));
        if !starts_number {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric()
                || bytes[index] == b'_'
                || (bytes[index] == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)))
        {
            index += 1;
        }
        let literal = &code[start..index];
        let digits: String = literal
            .chars()
            .take_while(|ch| ch.is_ascii_digit() || *ch == '_' || *ch == '.')
            .filter(|ch| *ch != '_')
            .collect();
        if digits.parse::<f64>().is_ok_and(|value| value <= 1.0) {
            continue;
        }
        let before = code[..start].trim_end();
        let after = code[index..].trim_start();
        let call_argument = |name: &str| {
            let open = before.rfind(&format!(".{name}("));
            open.is_some_and(|open| !code[open..start].contains(')'))
        };
        let compared = ["<=", ">=", "..=", ".."]
            .iter()
            .any(|op| before.ends_with(op) || after.starts_with(op))
            || (before.ends_with('<') && !before.ends_with("<<"))
            || (before.ends_with('>') && !before.ends_with("->") && !before.ends_with("=>"))
            || after.starts_with('<')
            || (after.starts_with('>') && !after.starts_with(">>"))
            || ["min", "max", "take", "truncate", "clamp"]
                .iter()
                .any(|name| call_argument(name));
        if compared {
            let line_start = code[..start].rfind('\n').map_or(0, |at| at + 1);
            let line_end = code[index..].find('\n').map_or(code.len(), |at| index + at);
            found.push(format!("{file}: {}", code[line_start..line_end].trim()));
        }
    }
    found
}

#[test]
fn no_core_source_bounds_a_value_with_a_bare_number() {
    let sources = [
        ("mod.rs", include_str!("mod.rs")),
        ("artwork.rs", include_str!("artwork.rs")),
        ("assertions.rs", include_str!("assertions.rs")),
        ("charts.rs", include_str!("charts.rs")),
        ("colour.rs", include_str!("colour.rs")),
        ("comments.rs", include_str!("comments.rs")),
        ("create.rs", include_str!("create.rs")),
        ("error.rs", include_str!("error.rs")),
        ("fonts.rs", include_str!("fonts.rs")),
        ("groups.rs", include_str!("groups.rs")),
        ("inherit.rs", include_str!("inherit.rs")),
        ("inventory.rs", include_str!("inventory.rs")),
        ("layout.rs", include_str!("layout.rs")),
        ("operations/mod.rs", include_str!("operations/mod.rs")),
        (
            "operations/assertions.rs",
            include_str!("operations/assertions.rs"),
        ),
        (
            "operations/authoring.rs",
            include_str!("operations/authoring.rs"),
        ),
        ("operations/charts.rs", include_str!("operations/charts.rs")),
        (
            "operations/geometry.rs",
            include_str!("operations/geometry.rs"),
        ),
        (
            "operations/insertion.rs",
            include_str!("operations/insertion.rs"),
        ),
        ("operations/layout.rs", include_str!("operations/layout.rs")),
        ("operations/notes.rs", include_str!("operations/notes.rs")),
        ("operations/patch.rs", include_str!("operations/patch.rs")),
        ("operations/shapes.rs", include_str!("operations/shapes.rs")),
        (
            "operations/structure.rs",
            include_str!("operations/structure.rs"),
        ),
        ("operations/tables.rs", include_str!("operations/tables.rs")),
        ("operations/text.rs", include_str!("operations/text.rs")),
        (
            "operations/text_format.rs",
            include_str!("operations/text_format.rs"),
        ),
        (
            "operations/text_replace.rs",
            include_str!("operations/text_replace.rs"),
        ),
        ("parts.rs", include_str!("parts.rs")),
        ("paths.rs", include_str!("paths.rs")),
        ("preview_images.rs", include_str!("preview_images.rs")),
        ("render.rs", include_str!("render.rs")),
        ("session.rs", include_str!("session.rs")),
        ("tables.rs", include_str!("tables.rs")),
        ("xml.rs", include_str!("xml.rs")),
    ];
    // A new module must join this scan: each `mod name;` a scanned file
    // declares lives in `name.rs` or `name/mod.rs` in that file's directory.
    let scanned: BTreeSet<String> = sources.iter().map(|(file, _)| (*file).into()).collect();
    let modules: BTreeSet<String> = sources
        .iter()
        .flat_map(|(file, source)| {
            let dir = match file.strip_suffix("mod.rs") {
                Some(dir) => dir.to_owned(),
                None => format!("{}/", file.trim_end_matches(".rs")),
            };
            let scanned = &scanned;
            source
                .lines()
                .filter_map(|line| line.strip_prefix("mod ")?.strip_suffix(';'))
                .filter(|name| {
                    !matches!(
                        *name,
                        "limits"
                            | "tests"
                            | "artwork_tests"
                            | "assertions_tests"
                            | "authoring_tests"
                            | "charts_tests"
                            | "colour_tests"
                            | "comments_tests"
                            | "corpus_tests"
                            | "geometry_tests"
                            | "groups_tests"
                            | "image_zorder_tests"
                            | "inherit_tests"
                            | "insertion_tests"
                            | "inventory_tests"
                            | "layout_remap_tests"
                            | "layout_tests"
                            | "notes_tests"
                            | "paragraph_layout_tests"
                            | "schema_tests"
                            | "structure_tests"
                            | "table_edit_tests"
                            | "table_insert_tests"
                            | "tables_tests"
                            | "text_format_tests"
                    )
                })
                .map(move |name| {
                    let directory_module = format!("{dir}{name}/mod.rs");
                    if scanned.contains(&directory_module) {
                        directory_module
                    } else {
                        format!("{dir}{name}.rs")
                    }
                })
        })
        .collect();
    assert_eq!(
        modules,
        scanned
            .iter()
            .filter(|file| *file != "mod.rs")
            .cloned()
            .collect()
    );
    let found: Vec<String> = sources
        .iter()
        .flat_map(|(file, source)| bare_bounds(file, &code_only(source)))
        .collect();
    assert!(
        found.is_empty(),
        "name these bounds in limits.rs and expose them in SlidesResourceLimits: {found:#?}"
    );
    // A bound written as a named constant outside limits.rs passes the
    // literal scan, so only these, none of which bounds an input, may be
    // declared elsewhere.
    let declared: BTreeSet<String> = sources
        .iter()
        .flat_map(|(_, source)| numeric_constants(&code_only(source)))
        .collect();
    assert_eq!(
        declared,
        BTreeSet::from([
            // PowerPoint's size for text nothing in the package sizes.
            "APPLICATION_DEFAULT_FONT_SIZE".to_owned(),
            // Float slack when a laid-out line or block meets its box.
            "FIT_TOLERANCE".to_owned(),
            // The weight of a face that is not bold (CSS `normal`).
            "REGULAR_WEIGHT".to_owned(),
            // Line spacing for text without `lnSpc`, as a multiple of size.
            "DEFAULT_LINE_HEIGHT_FACTOR".to_owned(),
            // Operations `create` writes per slide; a compile-time assertion
            // keeps it within MAX_TRANSACTION_OPERATIONS.
            "EDITS_PER_SLIDE".to_owned(),
            // The schema's lowest slide id (ST_SlideId), a format rule a new
            // slide's id obeys, not a bound on input.
            "FIRST_SLIDE_ID".to_owned(),
            // A picture's natural size, 96 pixels to the inch: a unit
            // conversion, not a bound.
            "POINTS_PER_PIXEL".to_owned(),
            // A chart's fixed layout metrics (charts.rs): lengths in points,
            // a bar group's share of its slot, and a label's estimated width
            // per character as a share of its size. They place shapes in a
            // box `check_box` already bounds.
            "PADDING".to_owned(),
            "GAP".to_owned(),
            "TITLE_SIZE".to_owned(),
            "TITLE_HEIGHT".to_owned(),
            "LABEL_SIZE".to_owned(),
            "LABEL_HEIGHT".to_owned(),
            "LEGEND_ROW".to_owned(),
            "LEGEND_KEY".to_owned(),
            "BAR_SHARE".to_owned(),
            "GRID_WIDTH".to_owned(),
            "AXIS_WIDTH".to_owned(),
            "LINE_WIDTH".to_owned(),
            "WEDGE_OUTLINE".to_owned(),
            "CHARACTER_WIDTH".to_owned(),
            // The path space a chart's pie wedge is written in, stretched
            // onto its box (operations/charts.rs).
            "WEDGE_SPACE".to_owned(),
            // Colour arithmetic (colour.rs): linear-RGB components' full
            // scale and the gamma to them from sRGB, as LibreOffice's.
            "LINEAR_MAX".to_owned(),
            "GAMMA".to_owned(),
            // How many of a slide's objects a missing-shape refusal names
            // (mod.rs): it bounds a message, not an input.
            "MAX_LISTED_SHAPES".to_owned(),
        ]),
        "name new bounds in limits.rs and expose them in SlidesResourceLimits"
    );
    // The scans can fail: each shape of bound they look for is caught.
    for probe in [
        "if count > 250_000 {",
        "if 4096 < height {",
        "let width = width.clamp(MIN_RENDER_WIDTH, 1920);",
        ".take(limit.min(200))",
        ".chars().take(500)",
        "text.truncate(500);",
        "(1.0..=400.0).contains(&size)",
    ] {
        assert_eq!(bare_bounds("probe", probe).len(), 1, "scan missed {probe}");
    }
    assert_eq!(
        numeric_constants(&code_only(
            "const MAX_TEXT_LINES: usize = 5_000;\n\
             fn f() { const INNER: u32 = 9; }\n\
             pub(super) static CAP: f64 = 2.0;\n\
             const _: () = assert!(true);\n\
             pub(super) const TEMPLATE: &[u8] = b\"x\";\n\
             const fn g(x: u32) -> &'static str { \"y\" }"
        )),
        BTreeSet::from(["CAP".into(), "INNER".into(), "MAX_TEXT_LINES".into()])
    );
    for allowed in [
        "if index > 1 {",
        "fn f() -> Vec<u8> { match x { 3 => 4 } }",
        "let emu = value * 12700.0;",
        r#"let s = "x > 4096";"#,
    ] {
        assert!(
            bare_bounds("probe", &code_only(allowed)).is_empty(),
            "scan flagged {allowed}"
        );
    }
}

#[test]
fn edit_refusals_quote_their_limit_and_fire_just_past_it() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let shape = document.descriptor.slides[0]
        .shapes
        .iter()
        .find(|shape| shape.text().contains("Revenue increased"))
        .unwrap();
    let anchor = shape.anchor.clone();
    let set_text = |text: String| SlidesOperation::SetText {
        anchor: anchor.clone(),
        text,
    };
    let limit = RESOURCE_LIMITS.max_transaction_operations;

    // Operations per transaction: the limit is admitted, one more is not.
    let current = shape.text();
    let at_limit = vec![set_text(current.clone()); limit];
    assert!(document.apply(&transaction(&document, at_limit)).is_ok());
    let past_limit = vec![set_text(current); limit + 1];
    assert_refused(
        document.apply(&transaction(&document, past_limit)),
        &format!("1–{limit}"),
    );

    // Text bytes.
    let limit = RESOURCE_LIMITS.max_text_bytes;
    let (written, receipt) = document
        .apply(&transaction(&document, vec![set_text("x".repeat(limit))]))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(written.shape(&anchor).unwrap().text().len(), limit);
    assert_refused(
        document.apply(&transaction(
            &document,
            vec![set_text("x".repeat(limit + 1))],
        )),
        &limit.to_string(),
    );

    // Font size: both ends and the decimal places are admitted exactly.
    // Values are built the way the reader parses `sz` (hundredths / 100), so
    // they compare exactly after the round trip.
    let (min, max) = (RESOURCE_LIMITS.min_font_size, RESOURCE_LIMITS.max_font_size);
    let scale = 10f64.powi(RESOURCE_LIMITS.font_size_decimals as i32);
    let nudge = |value: f64, units: f64, scale: f64| (value * scale + units) / scale;
    let set_size = |font_size: f64| {
        transaction(
            &document,
            vec![SlidesOperation::SetFontSize {
                anchor: anchor.clone(),
                font_size,
            }],
        )
    };
    for admitted in [min, max, nudge(min, 1.0, scale)] {
        let (written, receipt) = document.apply(&set_size(admitted)).unwrap();
        assert!(receipt.verification.passed, "{admitted} pt");
        assert!(written.shape(&anchor).unwrap().paragraphs[0].runs[0].size == admitted);
    }
    let quoted = format!(
        "{min}–{max} points with at most {} decimal",
        RESOURCE_LIMITS.font_size_decimals
    );
    for refused in [
        nudge(min, -1.0, scale),
        nudge(max, 1.0, scale),
        nudge(min, 1.0, scale * 10.0),
    ] {
        assert_refused(document.apply(&set_size(refused)), &quoted);
    }

    // Geometry values.
    let limit = RESOURCE_LIMITS.max_geometry_value;
    let mut rect = shape.rect.unwrap();
    rect.x = limit;
    let set_rect = |rect: SlideRect| {
        transaction(
            &document,
            vec![SlidesOperation::SetGeometry {
                anchor: anchor.clone(),
                rect,
            }],
        )
    };
    assert!(
        document
            .apply(&set_rect(rect))
            .unwrap()
            .1
            .verification
            .passed
    );
    rect.x = limit + 1.0;
    assert_refused(document.apply(&set_rect(rect)), &format!("±{limit}"));

    // Slides per creation request. `create` writes three operations per
    // slide in one transaction, which a compile-time assertion keeps within
    // the transaction limit; the limit itself exercises that transaction.
    let limit = RESOURCE_LIMITS.max_created_slides;
    let specs = vec![
        SlidesCreateSlide {
            title: "Slide".into(),
            bullets: vec!["Point".into()],
            notes: vec!["Note".into()],
        };
        limit + 1
    ];
    let created = SlidesDocument::create(&specs[..limit]).unwrap();
    assert_eq!(created.descriptor.slides.len(), limit);
    let error = SlidesDocument::create(&specs).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::RefusedEdit);
    assert!(
        error.message.contains(&format!("1–{limit} slides")),
        "{error:?}"
    );
}

#[test]
fn open_refusals_quote_their_limit_and_fire_just_past_it() {
    // Slides per deck.
    let limit = RESOURCE_LIMITS.max_slides;
    let empty = slide_xml("");
    let deck = SlidesDocument::open(deck_with_slides(&vec![empty.clone(); limit])).unwrap();
    assert_eq!(deck.descriptor.slides.len(), limit);
    assert_open_refused(deck_with_slides(&vec![empty; limit + 1]), limit);

    // Shapes on one slide.
    let limit = RESOURCE_LIMITS.max_shapes_per_slide;
    let deck = SlidesDocument::open(deck_with_slides(&[slide_xml(&shapes(limit, ""))])).unwrap();
    assert_eq!(deck.descriptor.slides[0].shapes.len(), limit);
    assert_open_refused(
        deck_with_slides(&[slide_xml(&shapes(limit + 1, ""))]),
        limit,
    );

    // Shapes across the deck: the smallest number of slides, each under the
    // per-slide cap, that holds exactly the limit, then one shape more.
    let limit = RESOURCE_LIMITS.max_deck_shapes;
    let per_slide = RESOURCE_LIMITS.max_shapes_per_slide - 1;
    let full = slide_xml(&shapes(per_slide, ""));
    let mut slides = vec![full; limit / per_slide];
    slides.push(slide_xml(&shapes(limit % per_slide, "")));
    let deck = SlidesDocument::open(deck_with_slides(&slides)).unwrap();
    let total: usize = deck.descriptor.slides.iter().map(|s| s.shapes.len()).sum();
    assert_eq!(total, limit);
    *slides.last_mut().unwrap() = slide_xml(&shapes(limit % per_slide + 1, ""));
    assert_open_refused(deck_with_slides(&slides), limit);

    // Elements in one XML part: sld, cSld, spTree and extLst plus filler.
    let limit = RESOURCE_LIMITS.max_xml_elements;
    let filler =
        |count: usize| slide_xml(&format!("<p:extLst>{}</p:extLst>", "<a:x/>".repeat(count)));
    assert!(SlidesDocument::open(deck_with_slides(&[filler(limit - 4)])).is_ok());
    assert_open_refused(deck_with_slides(&[filler(limit - 3)]), limit);

    // Nesting depth, counted the same way.
    let limit = RESOURCE_LIMITS.max_xml_depth;
    let nested = |depth: usize| {
        slide_xml(&format!(
            "<p:extLst>{}{}</p:extLst>",
            "<a:x>".repeat(depth),
            "</a:x>".repeat(depth)
        ))
    };
    assert!(SlidesDocument::open(deck_with_slides(&[nested(limit - 4)])).is_ok());
    assert_open_refused(deck_with_slides(&[nested(limit - 3)]), limit);

    // Slide edge, in points.
    let limit = RESOURCE_LIMITS.max_slide_edge_points;
    let with_width = |points: f64| {
        patched_report("ppt/presentation.xml", |xml| {
            xml.replace(r#"cx="9144000""#, &format!(r#"cx="{}""#, points * 12700.0))
        })
    };
    assert_eq!(
        SlidesDocument::open(with_width(limit))
            .unwrap()
            .descriptor
            .width,
        limit
    );
    assert_open_refused(with_width(limit + 1.0), format!("at most {limit} points"));

    // Any coordinate read from slide XML, in EMU.
    let limit = RESOURCE_LIMITS.max_coordinate_emu;
    let package = Package::open(REPORT, LIMITS).unwrap();
    let slide = package.xml("ppt/slides/slide1.xml").unwrap();
    let original = slide
        .split("<a:off ")
        .nth(1)
        .unwrap()
        .split("/>")
        .next()
        .unwrap();
    let with_x = |emu: i64| {
        patched_report("ppt/slides/slide1.xml", |xml| {
            let y = original.split("y=").nth(1).unwrap();
            xml.replacen(original, &format!(r#"x="{emu}" y={y}"#), 1)
        })
    };
    assert!(SlidesDocument::open(with_x(limit)).is_ok());
    assert_open_refused(with_x(limit + 1), format!("±{limit} EMU"));

    // Package bytes: glass-opc quotes the same number, in MiB.
    let limit = RESOURCE_LIMITS.max_source_bytes;
    assert_open_refused(vec![0; limit + 1], format!("{} MiB", limit / (1024 * 1024)));
}

#[test]
fn render_and_search_bounds_hold_at_their_limits() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let png_width = |png: Vec<u8>| u32::from_be_bytes(png[16..20].try_into().unwrap());
    assert_eq!(
        png_width(document.render_png(0, 1).unwrap()),
        RESOURCE_LIMITS.min_render_width
    );
    assert_eq!(
        png_width(document.render_png(0, u32::MAX).unwrap()),
        RESOURCE_LIMITS.max_render_width
    );
    // A slide 100 times taller than wide needs a raster past the height cap
    // even at the narrowest width.
    let tall = patched_report("ppt/presentation.xml", |xml| {
        xml.replace(
            r#"cx="9144000" cy="5143500""#,
            r#"cx="1270000" cy="127000000""#,
        )
    });
    let error = SlidesDocument::open(tall)
        .unwrap()
        .render_png(0, 1)
        .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::LimitExceeded);
    assert!(
        error
            .message
            .contains(&format!("{}px", RESOURCE_LIMITS.max_render_height)),
        "{error:?}"
    );

    let hits = RESOURCE_LIMITS.max_search_hits;
    let excerpt = RESOURCE_LIMITS.max_search_excerpt_chars;
    let deck = deck_with_slides(&[slide_xml(&shapes(hits + 1, &"q".repeat(excerpt + 1)))]);
    let found = SlidesDocument::open(deck).unwrap().search("q", usize::MAX);
    assert_eq!(found.len(), hits);
    assert!(found.iter().all(|hit| hit.text.chars().count() == excerpt));

    // A retained object keeps its text up to the cap, then says the rest is
    // not searchable. A two-byte character counts once.
    let cap = RESOURCE_LIMITS.max_retained_text_chars;
    let quoted = format!("Only the first {cap} characters");
    for (length, cut) in [(cap, false), (cap + 1, true)] {
        let table = format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="9" name="Wide"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>{}</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
            "\u{e9}".repeat(length)
        );
        let document = SlidesDocument::open(deck_with_slides(&[slide_xml(&table)])).unwrap();
        let shape = &document.descriptor.slides[0].shapes[0];
        assert_eq!(shape.retained_text.chars().count(), cap);
        assert_eq!(
            shape
                .warnings
                .iter()
                .any(|warning| warning.contains(&quoted)),
            cut,
            "{:?}",
            shape.warnings
        );
    }
}

#[test]
fn oversized_image_bytes_keep_the_original_and_quote_the_preview_limits() {
    let original = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let media_part = original.descriptor.slides[0]
        .shapes
        .iter()
        .find_map(|shape| shape.media_part.clone())
        .unwrap();
    // Only the PNG signature is read before the byte checks.
    for (size, quoted) in [
        (
            RESOURCE_LIMITS.max_image_preview_bytes + 1,
            format!(
                "{} MiB preview limit",
                RESOURCE_LIMITS.max_image_preview_bytes / (1024 * 1024)
            ),
        ),
        (
            RESOURCE_LIMITS.image_preview_budget_bytes + 1,
            format!(
                "{} MiB preview limit",
                RESOURCE_LIMITS.max_image_preview_bytes / (1024 * 1024)
            ),
        ),
    ] {
        let mut image = b"\x89PNG\r\n\x1a\n".to_vec();
        image.resize(size, 0);
        let bytes = save_patched(
            REPORT,
            &PartPatches::from([(media_part.clone(), Some(image.clone()))]),
        )
        .unwrap();
        let document = SlidesDocument::open(bytes.clone()).unwrap();
        let picture = document.descriptor.slides[0]
            .shapes
            .iter()
            .find(|shape| shape.media_part.as_deref() == Some(&media_part))
            .unwrap();
        assert!(picture.image_data_url.is_none());
        assert!(
            picture
                .warnings
                .iter()
                .any(|warning| warning.contains(&quoted)),
            "{quoted}: {:?}",
            picture.warnings
        );
        assert_eq!(
            Package::open(&bytes, LIMITS)
                .unwrap()
                .part(&media_part)
                .unwrap(),
            image
        );
    }
}
