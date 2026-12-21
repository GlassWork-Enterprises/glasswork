//! `insert_image` and `set_z_order` on the real corpus and a created deck:
//! the picture's id, media part, relationship, content type and
//! description; its natural size; refusals, including malformed and
//! oversized image headers; replay without the bytes; and stacking moves
//! that change nothing but the moved element's place.
use super::structure_tests::{apply, assert_refused, REPORT, SLIDE_1, SLIDE_2};
use super::*;
use crate::opc_package::{self, PartPatches};
use sha2::Digest;
use std::io::Cursor;

fn rect(x: f64, y: f64, width: f64, height: f64) -> SlideRect {
    SlideRect {
        x,
        y,
        width,
        height,
        rotation: 0.0,
    }
}

fn anchor(part: &str, shape_id: &str) -> SlidesAnchor {
    SlidesAnchor {
        part: part.into(),
        shape_id: shape_id.into(),
    }
}

fn encoded(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(width, height, image::Rgb([30, 90, 150]))
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, image::ImageFormat::Png)
}

fn picture(part: &str, rect: Option<SlideRect>, bytes: Vec<u8>, alt_text: &str) -> SlidesOperation {
    SlidesOperation::InsertImage {
        part: part.into(),
        rect,
        image: SlidesImageSpec {
            bytes,
            alt_text: alt_text.into(),
        },
    }
}

fn z_order(part: &str, shape_id: &str, position: SlidesZOrder) -> SlidesOperation {
    SlidesOperation::SetZOrder {
        anchor: anchor(part, shape_id),
        position,
    }
}

fn slide<'a>(document: &'a SlidesDocument, part: &str) -> &'a Slide {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .unwrap()
}

fn part_of(document: &SlidesDocument, part: &str) -> Vec<u8> {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .part(part)
        .unwrap()
        .to_vec()
}

fn xml_of(document: &SlidesDocument, part: &str) -> String {
    String::from_utf8(part_of(document, part)).unwrap()
}

/// `source` with each `(part, bytes)` added or replacing that part whole.
fn patched(source: &[u8], parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let patches: PartPatches = parts
        .iter()
        .map(|(part, bytes)| ((*part).to_owned(), Some(bytes.clone())))
        .collect();
    opc_package::save_patched(source, &patches).unwrap()
}

fn ids(document: &SlidesDocument, part: &str) -> Vec<String> {
    slide(document, part)
        .shapes
        .iter()
        .map(|shape| shape.anchor.shape_id.clone())
        .collect()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A PNG signature, a well-formed IHDR claiming `width` by `height` 8-bit
/// RGB pixels, and an empty IDAT: a header an attacker controls, over no
/// image data.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut header = b"IHDR".to_vec();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for chunk in [header, b"IDAT".to_vec()] {
        png.extend((chunk.len() as u32 - 4).to_be_bytes());
        png.extend(&chunk);
        png.extend(crc32(&chunk).to_be_bytes());
    }
    png
}

#[test]
fn a_picture_on_report_slide_one_lands_on_top_with_its_own_media_and_relationship() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let bytes = png(120, 60);
    let (output, receipt) = apply(
        REPORT,
        vec![picture(
            SLIDE_1,
            Some(rect(400.0, 250.0, 120.0, 60.0)),
            bytes.clone(),
            "Revenue by quarter & region",
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    // Report slide 1's ids run 1 (the tree) to 5 (its picture), and its
    // relationships to rId3; the deck has image1.png and PNG and JPEG
    // Defaults, so only the slide and its rels change.
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    assert_eq!(
        receipt.preservation.parts_patched,
        ["ppt/slides/_rels/slide1.xml.rels", SLIDE_1]
    );
    assert_eq!(receipt.preservation.parts_added, ["ppt/media/image2.png"]);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    let hash = format!("{:x}", sha2::Sha256::digest(&bytes));
    assert!(
        receipt.verification.checks[0].contains(&hash)
            && receipt.verification.checks[0].contains("ppt/media/image2.png"),
        "{:?}",
        receipt.verification.checks
    );
    // Reopened from the saved bytes alone.
    let reopened = SlidesDocument::open(output.source_bytes().to_vec()).unwrap();
    let (before, after) = (slide(&source, SLIDE_1), slide(&reopened, SLIDE_1));
    assert_eq!(
        &after.shapes[..before.shapes.len()],
        before.shapes.as_slice()
    );
    assert_eq!(after.shapes.len(), before.shapes.len() + 1);
    let added = after.shapes.last().unwrap();
    assert_eq!(
        (
            added.name.as_str(),
            added.kind.as_str(),
            added.geometry.as_str()
        ),
        ("Picture 6", "image", "rect")
    );
    assert_eq!(added.rect, Some(rect(400.0, 250.0, 120.0, 60.0)));
    assert_eq!(added.media_part.as_deref(), Some("ppt/media/image2.png"));
    assert!(added
        .image_data_url
        .as_deref()
        .is_some_and(|url| url.starts_with("data:image/png;base64,")));
    assert!(added.geometry_editable && added.placeholder.is_none());
    assert_eq!(part_of(&reopened, "ppt/media/image2.png"), bytes);
    let xml = xml_of(&reopened, SLIDE_1);
    assert!(xml
        .contains(r#"<p:cNvPr id="6" name="Picture 6" descr="Revenue by quarter &amp; region"/>"#));
    assert!(xml.contains(r#"<a:blip r:embed="rId4"/>"#), "{xml}");
    assert!(xml.ends_with(
        "</p:pic></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
    ));
    let rels = xml_of(&reopened, "ppt/slides/_rels/slide1.xml.rels");
    assert!(rels.contains(r#"<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image2.png"/>"#));
    // The receipt's post-state carries the media part's name, never pixels.
    let wire = serde_json::to_string(&receipt).unwrap();
    assert!(
        !wire.contains("base64") && wire.len() < 40_000,
        "{}",
        wire.len()
    );
}

#[test]
fn a_picture_without_a_box_takes_its_natural_size_centred_and_shrinks_to_fit() {
    for (width, height, expected) in [
        // 200 × 100 px is 150 × 75 pt: centred on the 720 × 405 pt slide.
        (200, 100, rect(285.0, 165.0, 150.0, 75.0)),
        // 2000 × 500 px is 1500 × 375 pt: scaled by 0.48 to the slide's width.
        (2000, 500, rect(0.0, 112.5, 720.0, 180.0)),
        // 400 × 1200 px is 300 × 900 pt: scaled by 0.45 to its height.
        (400, 1200, rect(292.5, 0.0, 135.0, 405.0)),
    ] {
        let (output, receipt) = apply(
            REPORT,
            vec![picture(SLIDE_2, None, png(width, height), "Chart")],
        )
        .unwrap();
        assert!(receipt.verification.passed);
        let placed = slide(&output, SLIDE_2).shapes.last().unwrap().rect.unwrap();
        for (actual, wanted) in [
            (placed.x, expected.x),
            (placed.y, expected.y),
            (placed.width, expected.width),
            (placed.height, expected.height),
        ] {
            assert!((actual - wanted).abs() < 0.001, "{placed:?} {expected:?}");
        }
    }
}

#[test]
fn pictures_take_fresh_names_ids_and_relationships_and_cover_their_content_type() {
    // A created deck has a JPEG Default but none for PNG, and no media.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["One".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let part = created.descriptor().slides[0].part.clone();
    let before_ids = ids(&created, &part);
    let (output, receipt) = apply(
        created.source_bytes(),
        vec![
            picture(&part, None, png(64, 64), "Logo"),
            picture(
                &part,
                Some(rect(10.0, 10.0, 80.0, 60.0)),
                encoded(40, 30, image::ImageFormat::Jpeg),
                "Photo",
            ),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(
        receipt.preservation.parts_added,
        ["ppt/media/image1.png", "ppt/media/image2.jpeg"]
    );
    assert!(receipt
        .preservation
        .parts_patched
        .contains(&"[Content_Types].xml".to_owned()));
    let types = xml_of(&output, "[Content_Types].xml");
    assert_eq!(
        types
            .matches(r#"<Default Extension="png" ContentType="image/png"/>"#)
            .count(),
        1
    );
    assert_eq!(types.matches(r#"Extension="jpeg""#).count(), 1);
    assert!(!types.contains("/ppt/media/"));
    let after_ids = ids(&output, &part);
    assert_eq!(after_ids[..before_ids.len()], before_ids[..]);
    let added = &slide(&output, &part).shapes[before_ids.len()..];
    assert_eq!(added.len(), 2);
    assert_ne!(added[0].anchor, added[1].anchor);
    assert_eq!(
        receipt.created_shapes,
        [added[0].anchor.clone(), added[1].anchor.clone()]
    );
    assert_eq!(
        added
            .iter()
            .map(|shape| shape.media_part.clone().unwrap())
            .collect::<Vec<_>>(),
        ["ppt/media/image1.png", "ppt/media/image2.jpeg"]
    );
    assert!(added.iter().all(|shape| shape.kind == "image"));
}

#[test]
fn media_names_skip_every_number_in_use_and_a_conflicting_default_gets_an_override() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    // The deck already holds image7.jpeg, and its PNG Default names another type.
    let types = xml_of(&source, "[Content_Types].xml").replace(
        r#"<Default Extension="png" ContentType="image/png"/>"#,
        r#"<Default Extension="PNG" ContentType="image/x-png"/>"#,
    );
    let deck = patched(
        REPORT,
        &[
            ("ppt/media/image7.jpeg", vec![0xFF, 0xD8]),
            ("[Content_Types].xml", types.into_bytes()),
        ],
    );
    let (output, receipt) = apply(&deck, vec![picture(SLIDE_1, None, png(8, 8), "Dot")]).unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(receipt.preservation.parts_added, ["ppt/media/image8.png"]);
    assert!(xml_of(&output, "[Content_Types].xml").ends_with(
        r#"<Override PartName="/ppt/media/image8.png" ContentType="image/png"/></Types>"#
    ));
}

#[test]
fn a_slide_binding_r_elsewhere_gets_the_relationships_namespace_on_the_picture() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let rebound = xml_of(&source, SLIDE_1).replace(
        r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#,
        r#"xmlns:r="urn:example:other""#,
    );
    let deck = patched(REPORT, &[(SLIDE_1, rebound.into_bytes())]);
    let (output, receipt) = apply(&deck, vec![picture(SLIDE_1, None, png(8, 8), "Dot")]).unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert!(xml_of(&output, SLIDE_1).contains(
        r#"<p:pic xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:nvPicPr><p:cNvPr id="6""#
    ));
}

#[test]
fn invalid_pictures_refuse_the_whole_transaction() {
    let valid = SlidesOperation::InsertTextBox {
        part: SLIDE_1.into(),
        rect: rect(72.0, 300.0, 200.0, 40.0),
        text: "Valid".into(),
        font_size: None,
    };
    let mut truncated = png(32, 32);
    truncated.truncate(truncated.len() / 2);
    let mut oversized = b"\x89PNG\r\n\x1a\n".to_vec();
    oversized.resize(RESOURCE_LIMITS.max_image_preview_bytes + 1, 0);
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
    let refusals = [
        (
            picture(SLIDE_1, None, Vec::new(), "Chart"),
            "carries no image bytes",
        ),
        (
            picture(SLIDE_1, None, oversized, "Chart"),
            "no larger than 8 MiB",
        ),
        (picture(SLIDE_1, None, gif, "Chart"), "Only PNG and JPEG"),
        (
            picture(SLIDE_1, None, b"not an image".to_vec(), "Chart"),
            "Only PNG and JPEG",
        ),
        // Headers an attacker controls: refused from the header, before
        // any raster is allocated.
        (
            picture(SLIDE_1, None, png_header(100_000, 100_000), "Chart"),
            "at most 8192 pixels on an edge",
        ),
        (
            picture(SLIDE_1, None, png_header(8192, 8192), "Chart"),
            "this one is 8192 by 8192",
        ),
        (
            picture(SLIDE_1, None, png_header(0, 10), "Chart"),
            "could not be read as PNG",
        ),
        // A sound header over missing or cut-off data.
        (
            picture(SLIDE_1, None, png_header(16, 16), "Chart"),
            "could not be read as PNG",
        ),
        (
            picture(SLIDE_1, None, truncated, "Chart"),
            "could not be read as PNG",
        ),
        (
            picture(SLIDE_1, None, vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00], "Chart"),
            "could not be read as JPEG",
        ),
        (
            picture(SLIDE_1, None, png(8, 8), " "),
            "needs a description",
        ),
        (picture(SLIDE_1, None, png(8, 8), "Two\nlines"), "one line"),
        (
            picture(SLIDE_1, None, png(8, 8), "Bell\u{7}"),
            "control characters",
        ),
        (
            picture(
                SLIDE_1,
                Some(rect(700.0, 10.0, 100.0, 40.0)),
                png(8, 8),
                "Chart",
            ),
            "A new object must lie on the slide",
        ),
    ];
    for (operation, quoted) in refusals {
        assert_refused(apply(REPORT, vec![valid.clone(), operation]), quoted);
    }
    let error = apply(
        REPORT,
        vec![picture("ppt/slides/slide9.xml", None, png(8, 8), "Chart")],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
}

#[test]
fn a_recorded_insertion_without_its_bytes_refuses_replay_and_says_why() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let mut transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Image test".into()),
        edits: vec![
            picture(SLIDE_1, None, png(30, 20), "Chart"),
            z_order(SLIDE_1, "6", SlidesZOrder::Back),
        ],
    };
    let (first, receipt) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(ids(&first, SLIDE_1), ["6", "2", "3", "4", "5"]);
    // With its bytes, replay is byte-identical.
    let (second, _) = document.apply(&transaction).unwrap();
    assert_eq!(first.source_bytes(), second.source_bytes());
    let replayed =
        verify_slides_transaction(REPORT.to_vec(), &transaction, first.source_bytes()).unwrap();
    assert_eq!(replayed.output_revision, receipt.output_revision);
    // As a host records it, the bytes are gone, and replay says so.
    if let SlidesOperation::InsertImage { image, .. } = &mut transaction.edits[0] {
        image.bytes.clear();
    }
    let wire = serde_json::to_value(&transaction).unwrap();
    assert_eq!(wire["edits"][0]["op"], "insert_image");
    assert_eq!(wire["edits"][0]["image"]["bytes"], serde_json::json!([]));
    assert_eq!(wire["edits"][1]["position"], "back");
    let error = document.apply(&transaction).unwrap_err();
    assert!(
        error.message.contains("carries no image bytes")
            && error
                .message
                .contains("insert the picture again from its file"),
        "{error:?}"
    );
    assert!(
        verify_slides_transaction(REPORT.to_vec(), &transaction, first.source_bytes()).is_err()
    );
    // The wire takes a picture without a box, and no unknown field.
    let parsed: SlidesOperation = serde_json::from_value(serde_json::json!(
        {"op": "insert_image", "part": SLIDE_1, "image": {"bytes": [1], "alt_text": "a"}}
    ))
    .unwrap();
    assert!(matches!(
        parsed,
        SlidesOperation::InsertImage { rect: None, .. }
    ));
    assert!(serde_json::from_value::<SlidesOperation>(serde_json::json!(
        {"op": "insert_image", "part": SLIDE_1, "image": {"bytes": [1], "alt_text": "a", "path": "/etc/passwd"}}
    ))
    .is_err());
    assert!(serde_json::from_value::<SlidesOperation>(serde_json::json!(
        {"op": "set_z_order", "anchor": anchor(SLIDE_1, "2"), "position": "top"}
    ))
    .is_err());
}

/// The slide XML without the element of the object `id` names.
fn without_object(xml: &str, id: &str) -> String {
    let marker = format!(r#"<p:cNvPr id="{id}" "#);
    let at = xml.find(&marker).unwrap();
    let start = xml[..at]
        .rfind("<p:sp>")
        .max(xml[..at].rfind("<p:pic>"))
        .unwrap();
    let end_tag = if xml[start..].starts_with("<p:pic>") {
        "</p:pic>"
    } else {
        "</p:sp>"
    };
    let end = start + xml[start..].find(end_tag).unwrap() + end_tag.len();
    format!("{}{}", &xml[..start], &xml[end..])
}

#[test]
fn each_stacking_move_changes_only_the_moved_elements_place() {
    // Report slide 1 draws title 2, body 3, rounded rectangle 4, picture 5.
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let before_xml = xml_of(&source, SLIDE_1);
    for (id, position, order) in [
        ("5", SlidesZOrder::Back, ["5", "2", "3", "4"]),
        ("2", SlidesZOrder::Front, ["3", "4", "5", "2"]),
        ("3", SlidesZOrder::Forward, ["2", "4", "3", "5"]),
        ("4", SlidesZOrder::Backward, ["2", "4", "3", "5"]),
        ("4", SlidesZOrder::Forward, ["2", "3", "5", "4"]),
        ("3", SlidesZOrder::Backward, ["3", "2", "4", "5"]),
    ] {
        let (output, receipt) = apply(REPORT, vec![z_order(SLIDE_1, id, position)]).unwrap();
        assert!(receipt.verification.passed, "{id} {position:?}");
        assert_eq!(ids(&output, SLIDE_1), order, "{id} {position:?}");
        assert_eq!(receipt.preservation.parts_patched, [SLIDE_1]);
        assert!(receipt.preservation.parts_added.is_empty());
        assert!(receipt.preservation.untouched_parts_byte_identical);
        // Every object is as it was, only reordered, and the moved
        // element's bytes are the source's.
        let (before, after) = (slide(&source, SLIDE_1), slide(&output, SLIDE_1));
        for shape in &after.shapes {
            assert!(before.shapes.contains(shape));
        }
        assert_eq!(after.title, before.title);
        let after_xml = xml_of(&output, SLIDE_1);
        assert_eq!(
            without_object(&after_xml, id),
            without_object(&before_xml, id)
        );
        assert_eq!(after_xml.len(), before_xml.len());
    }
}

#[test]
fn a_move_to_where_the_object_already_is_changes_nothing() {
    for (id, position) in [
        ("5", SlidesZOrder::Front),
        ("5", SlidesZOrder::Forward),
        ("2", SlidesZOrder::Back),
        ("2", SlidesZOrder::Backward),
    ] {
        let (output, receipt) = apply(REPORT, vec![z_order(SLIDE_1, id, position)]).unwrap();
        assert!(!receipt.verification.passed, "{id} {position:?}");
        assert!(receipt.preservation.parts_patched.is_empty());
        assert_eq!(ids(&output, SLIDE_1), ["2", "3", "4", "5"]);
    }
}

#[test]
fn stacking_keeps_animations_ids_and_works_on_what_the_transaction_added() {
    // Slide 2 animated: its timing names the table (3) and the link box (4).
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let timing = r#"<p:timing><p:bldLst><p:bldP spid="4" grpId="0"/><p:bldGraphic spid="3" grpId="0"/></p:bldLst></p:timing>"#;
    let animated = xml_of(&source, SLIDE_2).replace(
        "</p:clrMapOvr></p:sld>",
        &format!("</p:clrMapOvr>{timing}</p:sld>"),
    );
    let deck = patched(REPORT, &[(SLIDE_2, animated.into_bytes())]);
    let (output, receipt) = apply(
        &deck,
        vec![
            z_order(SLIDE_2, "4", SlidesZOrder::Back),
            SlidesOperation::InsertTextBox {
                part: SLIDE_2.into(),
                rect: rect(72.0, 300.0, 200.0, 40.0),
                text: "Added".into(),
                font_size: None,
            },
            // The new box is 5, one past the timing's highest spid.
            z_order(SLIDE_2, "5", SlidesZOrder::Backward),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(ids(&output, SLIDE_2), ["4", "2", "5", "3"]);
    assert!(xml_of(&output, SLIDE_2).contains(timing));
    let error = apply(REPORT, vec![z_order(SLIDE_1, "99", SlidesZOrder::Front)]).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
}
