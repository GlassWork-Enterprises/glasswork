//! `set_image_properties` and `replace_image` by placement index, through
//! the full apply, surgical save, reopen and verify path on the corpus's
//! drawings and on a created document's header picture.

use std::io::Cursor;

use sha2::{Digest, Sha256};

use crate::glass_docx::{
    unbound, DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxFirstPageHeader, DocxImageFormat,
    DocxImageOffsetTwips, DocxImagePlacement, DocxImageSizeTwips, DocxImageSpec, DocxNewParagraph,
    DocxOperation, DocxTransaction,
};

const MAIN: &str = "word/document.xml";

fn drawings() -> DocxDocument {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/drawings.docx");
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn png(width_twips: u32, height_twips: u32, alt_text: &str) -> DocxImageSpec {
    let pixels = image::RgbImage::from_fn(4, 2, |x, _| image::Rgb([x as u8 * 60, 90, 200]));
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    DocxImageSpec {
        bytes: bytes.into_inner(),
        format: DocxImageFormat::Png,
        width_twips,
        height_twips,
        alt_text: alt_text.into(),
    }
}

fn run(
    doc: &DocxDocument,
    edits: Vec<DocxOperation>,
    tracked: bool,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    doc.apply(&DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        track_changes: tracked,
        author: Some("Author".into()),
        date: None,
        edits,
    })
}

fn apply(doc: &DocxDocument, edits: Vec<DocxOperation>) -> DocxDocument {
    let (edited, receipt) = run(doc, edits, false).unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    assert!(receipt.steps.iter().all(|step| step.verified));
    DocxDocument::open(edited.source_bytes().to_vec()).unwrap()
}

fn placements(doc: &DocxDocument) -> Vec<DocxImagePlacement> {
    doc.image_placements().unwrap().placements
}

fn properties(
    placement: &DocxImagePlacement,
    size: Option<(u32, u32)>,
    alt_text: Option<&str>,
    offset: Option<(i32, i32)>,
) -> DocxOperation {
    DocxOperation::SetImageProperties {
        anchor: placement.anchor.clone(),
        placement_index: placement.placement_index,
        size_twips: size.map(|(width_twips, height_twips)| DocxImageSizeTwips {
            width_twips,
            height_twips,
        }),
        alt_text: alt_text.map(str::to_string),
        offset_twips: offset.map(|(horizontal_twips, vertical_twips)| DocxImageOffsetTwips {
            horizontal_twips,
            vertical_twips,
        }),
    }
}

/// Every `cx`/`cy` pair in the drawing XML of `part`: the frame's
/// `wp:extent` and the picture's own `a:ext`, in document order.
fn extents(doc: &DocxDocument, part: &str) -> Vec<(String, String)> {
    let package = doc.package().unwrap();
    let xml = package.xml(part).unwrap();
    xml.match_indices(":ext")
        .filter_map(|(at, _)| {
            let tag = &xml[at..at + xml[at..].find('>').unwrap()];
            let value = |name: &str| {
                let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
                Some(tag[start..start + tag[start..].find('"')?].to_string())
            };
            Some((value("cx")?, value("cy")?))
        })
        .collect()
}

#[test]
fn placements_read_a_floating_pictures_offsets_and_alignments() {
    let read = placements(&drawings());
    assert_eq!(read.len(), 3);
    assert!(
        read[0].position.is_none(),
        "inline pictures have no position"
    );
    let offset = read[1].position.as_ref().unwrap();
    assert_eq!(offset.horizontal.relative_from.as_deref(), Some("column"));
    assert_eq!(offset.horizontal.offset_twips, Some(2880)); // 1828800 EMU
    assert_eq!(offset.vertical.relative_from.as_deref(), Some("paragraph"));
    assert_eq!(offset.vertical.offset_twips, Some(360)); // 228600 EMU
    assert!(offset.horizontal.align.is_none());
    let aligned = read[2].position.as_ref().unwrap();
    assert_eq!(aligned.horizontal.align.as_deref(), Some("right"));
    assert_eq!(aligned.horizontal.relative_from.as_deref(), Some("margin"));
    assert_eq!(aligned.vertical.align.as_deref(), Some("top"));
    assert!(aligned.horizontal.offset_twips.is_none());
}

#[test]
fn resizing_writes_the_frame_and_the_pictures_own_extent_alike() {
    let doc = drawings();
    let before = placements(&doc);
    let edited = apply(
        &doc,
        vec![
            properties(&before[0], Some((1440, 720)), None, None),
            properties(&before[1], Some((2160, 1080)), None, None),
        ],
    );
    let after = placements(&edited);
    let size = |placement: &DocxImagePlacement| {
        placement
            .geometry
            .edit_size_twips
            .as_ref()
            .map(|size| (size.width_twips, size.height_twips))
    };
    assert_eq!(size(&after[0]), Some((1440, 720)));
    assert_eq!(size(&after[1]), Some((2160, 1080)));
    assert_eq!(size(&after[2]), size(&before[2]), "the third is untouched");
    let extents = extents(&edited, MAIN);
    // Each picture's wp:extent and its a:ext agree; the text box's own
    // extents (after them) are untouched.
    for (frame, own, expected) in [(0, 1, ("914400", "457200")), (2, 3, ("1371600", "685800"))] {
        assert_eq!(extents[frame], (expected.0.into(), expected.1.into()));
        assert_eq!(extents[own], extents[frame]);
    }
    assert_eq!(
        after[1].position, before[1].position,
        "resizing keeps its place"
    );
    assert_eq!(after[0].alt_text, before[0].alt_text);
}

#[test]
fn alt_text_is_written_where_absent_and_replaced_where_present() {
    let doc = drawings();
    let before = placements(&doc);
    assert!(before[0].alt_text.is_none());
    let described = "Revenue, 2016–2026: \"up\" & <steady>\nsecond line";
    let edited = apply(
        &doc,
        vec![
            properties(&before[0], None, Some(described), None),
            properties(&before[1], None, Some("Green square, moved"), None),
        ],
    );
    let after = placements(&edited);
    assert_eq!(after[0].alt_text.as_deref(), Some(described));
    assert_eq!(after[1].alt_text.as_deref(), Some("Green square, moved"));
    // As Word writes it: the picture's own name carries the same text, even
    // where it carried none before.
    let package = edited.package().unwrap();
    let xml = package.xml(MAIN).unwrap();
    let own: Vec<_> = xml
        .match_indices("<pic:cNvPr ")
        .map(|(at, _)| &xml[at..at + xml[at..].find('>').unwrap()])
        .collect();
    assert!(
        own[0].contains(
            r#"descr="Revenue, 2016–2026: &quot;up&quot; &amp; &lt;steady&gt;&#10;second line""#
        ),
        "{}",
        own[0]
    );
    assert!(
        own[1].contains(r#"descr="Green square, moved""#),
        "{}",
        own[1]
    );
    assert!(!own[2].contains("descr="), "the third picture is untouched");
    assert_eq!(after[0].geometry, before[0].geometry);
    assert_eq!(
        edited.descriptor().paragraphs.len(),
        doc.descriptor().paragraphs.len()
    );
}

#[test]
fn an_offset_rewrites_positions_and_alignments_keeping_their_frames() {
    let doc = drawings();
    let before = placements(&doc);
    let edited = apply(
        &doc,
        vec![
            properties(&before[1], None, None, Some((1440, -720))),
            properties(&before[2], None, None, Some((-360, 0))),
        ],
    );
    let after = placements(&edited);
    let moved = after[1].position.as_ref().unwrap();
    assert_eq!(moved.horizontal.offset_twips, Some(1440));
    assert_eq!(moved.vertical.offset_twips, Some(-720));
    assert_eq!(moved.horizontal.relative_from.as_deref(), Some("column"));
    assert_eq!(moved.vertical.relative_from.as_deref(), Some("paragraph"));
    let aligned = after[2].position.as_ref().unwrap();
    assert!(aligned.horizontal.align.is_none() && aligned.vertical.align.is_none());
    assert_eq!(aligned.horizontal.offset_twips, Some(-360));
    assert_eq!(aligned.vertical.offset_twips, Some(0));
    assert_eq!(aligned.horizontal.relative_from.as_deref(), Some("margin"));
    let package = edited.package().unwrap();
    let xml = package.xml(MAIN).unwrap();
    assert!(xml.contains(
        r#"<wp:positionH relativeFrom="margin"><wp:posOffset>-228600</wp:posOffset></wp:positionH>"#
    ));
    assert_eq!(after[2].geometry, before[2].geometry);
}

#[test]
fn image_properties_refuse_by_name_before_writing() {
    let doc = drawings();
    let read = placements(&doc);
    let refused = |edit: DocxOperation| run(&doc, vec![edit], false).unwrap_err();
    assert!(refused(properties(&read[0], None, None, Some((0, 0)))).contains("inline"));
    assert!(refused(properties(&read[0], None, None, None)).contains("needs size_twips"));
    assert!(refused(properties(&read[0], Some((0, 720)), None, None)).contains("1..=31680"));
    assert!(refused(properties(&read[0], Some((31681, 720)), None, None)).contains("1..=31680"));
    assert!(refused(properties(&read[1], None, None, Some((31681, 0)))).contains("±31680"));
    assert!(refused(properties(&read[0], None, Some("  "), None)).contains("alt_text"));
    // The index and the anchor must name the same picture.
    let mut elsewhere = properties(&read[1], Some((720, 720)), None, None);
    if let DocxOperation::SetImageProperties { anchor, .. } = &mut elsewhere {
        *anchor = read[0].anchor.clone();
    }
    assert!(refused(elsewhere).contains("not in the anchored paragraph"));
    let mut past = properties(&read[0], Some((720, 720)), None, None);
    if let DocxOperation::SetImageProperties {
        placement_index, ..
    } = &mut past
    {
        *placement_index = 3;
    }
    assert!(refused(past).contains("past the document's 3 image placements"));
    // simplePos places the picture instead of its offsets.
    let package = doc.package().unwrap();
    let xml = package
        .xml(MAIN)
        .unwrap()
        .replacen(r#"simplePos="0""#, r#"simplePos="1""#, 1);
    let simple = DocxDocument::open(
        crate::glass_docx::package::save_patched(
            doc.source_bytes(),
            &[(MAIN.to_string(), Some(xml.into_bytes()))].into(),
        )
        .unwrap(),
    )
    .unwrap();
    let read = placements(&simple);
    assert!(read[1].position.is_none());
    assert!(run(
        &simple,
        vec![properties(&read[1], None, None, Some((0, 0)))],
        false
    )
    .unwrap_err()
    .contains("simplePos"));
}

#[test]
fn tracked_image_properties_are_written_directly_and_say_so() {
    let doc = drawings();
    let read = placements(&doc);
    let (edited, receipt) = run(
        &doc,
        vec![properties(&read[0], Some((720, 720)), None, None)],
        true,
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert!(!receipt.steps[0].tracked);
    assert!(receipt.steps[0].warnings[0].contains("Track Changes does not record"));
    assert!(edited.descriptor().tracked_changes.is_empty());
}

#[test]
fn a_later_edit_to_the_same_picture_fails_the_earlier_promise() {
    let doc = drawings();
    let read = placements(&doc);
    let (_, receipt) = run(
        &doc,
        vec![
            properties(&read[0], Some((720, 720)), None, None),
            properties(&read[0], Some((1440, 1440)), None, None),
        ],
        false,
    )
    .unwrap();
    assert!(!receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    assert!(receipt.steps[1].verified);
    assert!(!receipt.verification.passed);
}

#[test]
fn replacing_by_placement_keeps_a_mixed_paragraphs_text_and_the_floating_frame() {
    let doc = drawings();
    let read = placements(&doc);
    let floating = &read[1];
    assert!(
        !floating.paragraph_image_only,
        "text sits beside this picture"
    );
    let image = png(1440, 720, "Blue bars");
    let package = doc.package().unwrap();
    let before = package.xml(MAIN).unwrap().to_string();
    let (_, spans) = super::image_placements::placements_in(&package, doc.descriptor()).unwrap();
    let span = spans[1];
    let (edited, receipt) = run(
        &doc,
        vec![DocxOperation::ReplaceImage {
            anchor: floating.anchor.clone(),
            image: image.clone(),
            placement_index: Some(1),
        }],
        false,
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    // The receipt names the image stored, since a ledger row keeps no pixels.
    let hash = format!("{:x}", Sha256::digest(&image.bytes));
    assert!(
        receipt.steps[0]
            .detail
            .contains(&format!("showing image {hash} stored as word/media/")),
        "{}",
        receipt.steps[0].detail
    );
    let edited = DocxDocument::open(edited.source_bytes().to_vec()).unwrap();
    let after = edited.package().unwrap().xml(MAIN).unwrap().to_string();
    // Everything outside the picture's frame element is byte-identical.
    let tail = before.len() - span.end;
    assert_eq!(after[..span.start], before[..span.start]);
    assert_eq!(after[after.len() - tail..], before[span.end..]);
    let frame = &after[span.start..after.len() - tail];
    assert!(frame.starts_with(&before[span.start..span.start + 60]));
    assert!(frame.contains(r#"<wp:wrapSquare wrapText="bothSides"/>"#));
    assert!(frame.contains(r#"<wp:docPr id="10" name="Picture 10" descr="Blue bars"/>"#));
    let swapped = &placements(&edited)[1];
    assert_eq!(swapped.position, floating.position);
    assert_eq!(swapped.kind, floating.kind);
    assert_eq!(
        swapped.media.as_ref().unwrap().content_hash,
        format!("{:x}", Sha256::digest(&image.bytes))
    );
    assert_eq!(
        swapped.geometry.edit_size_twips,
        Some(DocxImageSizeTwips {
            width_twips: 1440,
            height_twips: 720
        })
    );
    let placed = |placement: &DocxImagePlacement| DocxImagePlacement {
        anchor: unbound(&placement.anchor),
        ..placement.clone()
    };
    assert_eq!(
        placed(&placements(&edited)[2]),
        placed(&read[2]),
        "the other pictures stay"
    );
}

fn with_header_logo() -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Quarterly letter".into(),
            style: None,
        }],
        first_page_header: Some(DocxFirstPageHeader {
            text: Some("Fund name".into()),
            image: Some(png(1440, 720, "Old logo")),
        }),
        ..DocxCreateSpec::default()
    })
    .unwrap()
}

#[test]
fn a_header_logo_is_replaced_through_the_headers_own_relationships() {
    let doc = with_header_logo();
    let read = placements(&doc);
    assert_eq!(read.len(), 1);
    let logo = &read[0];
    assert_eq!(logo.anchor.part, "word/header1.xml");
    let main_rels = doc
        .package()
        .unwrap()
        .xml("word/_rels/document.xml.rels")
        .unwrap()
        .to_string();
    let image = png(2160, 720, "New logo");
    let edited = apply(
        &doc,
        vec![DocxOperation::ReplaceImage {
            anchor: logo.anchor.clone(),
            image: image.clone(),
            placement_index: Some(0),
        }],
    );
    let package = edited.package().unwrap();
    let rels = package.xml("word/_rels/header1.xml.rels").unwrap();
    assert!(
        rels.contains(r#"Target="media/image1.png""#),
        "the header's relationships name the new media: {rels}"
    );
    assert_eq!(package.part("word/media/image1.png").unwrap(), image.bytes);
    assert_eq!(
        package.xml("word/_rels/document.xml.rels").unwrap(),
        main_rels,
        "the main document's relationships are untouched"
    );
    let swapped = &placements(&edited)[0];
    assert_eq!(swapped.anchor.part, "word/header1.xml");
    assert_eq!(swapped.alt_text.as_deref(), Some("New logo"));
    assert_eq!(
        swapped.media.as_ref().unwrap().content_hash,
        format!("{:x}", Sha256::digest(&image.bytes))
    );
    // The header's text paragraph is untouched.
    let header_texts: Vec<_> = edited
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/header1.xml")
        .map(|paragraph| paragraph.text.clone())
        .collect();
    assert_eq!(header_texts, ["", "Fund name"]);
}

#[test]
fn a_header_logo_can_be_resized_and_described_in_place() {
    let doc = with_header_logo();
    let logo = &placements(&doc)[0];
    let edited = apply(
        &doc,
        vec![properties(
            logo,
            Some((2880, 1440)),
            Some("Fund logo"),
            None,
        )],
    );
    let after = &placements(&edited)[0];
    assert_eq!(after.alt_text.as_deref(), Some("Fund logo"));
    assert_eq!(
        after.geometry.edit_size_twips,
        Some(DocxImageSizeTwips {
            width_twips: 2880,
            height_twips: 1440
        })
    );
    assert_eq!(after.media, logo.media, "the picture's image is the same");
}

#[test]
fn replacement_without_an_index_keeps_its_old_shape_and_serialization() {
    // A replace_image without placement_index serializes as it always did,
    // so ledger rows written before it existed read and replay unchanged.
    let doc = with_header_logo();
    let logo = &placements(&doc)[0];
    let legacy = DocxOperation::ReplaceImage {
        anchor: logo.anchor.clone(),
        image: png(720, 360, "Logo"),
        placement_index: None,
    };
    let wire = serde_json::to_value(&legacy).unwrap();
    assert!(wire.get("placement_index").is_none(), "{wire}");
    assert_eq!(
        serde_json::from_value::<DocxOperation>(wire).unwrap(),
        legacy
    );
    // And it still refuses a header picture, as it always did.
    assert!(run(&doc, vec![legacy], false)
        .unwrap_err()
        .contains("main-body paragraphs"));
    // By index, a header picture's swap can be tracked: the old logo is
    // deleted and the new one inserted, in the header.
    let indexed = DocxOperation::ReplaceImage {
        anchor: logo.anchor.clone(),
        image: png(720, 360, "Logo"),
        placement_index: Some(0),
    };
    let (swapped, receipt) = run(&doc, vec![indexed], true).unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    assert!(receipt.steps[0].tracked);
    let changes = &swapped.descriptor().tracked_changes;
    assert_eq!(changes.len(), 2);
    assert!(changes
        .iter()
        .all(|change| change.identity.part == logo.anchor.part
            && change.author.as_deref() == Some("Author")));
}

#[test]
fn a_picture_in_a_text_box_is_refused_by_name() {
    let doc = drawings();
    let package = doc.package().unwrap();
    let xml = package.xml(MAIN).unwrap();
    let start = xml.find("<w:p><w:r><w:drawing><wp:inline").unwrap();
    let end = start + xml[start..].find("</w:p>").unwrap() + "</w:p>".len();
    let boxed = format!(
        "{}<w:p><w:r><w:pict><w:txbxContent>{}</w:txbxContent></w:pict></w:r></w:p>{}",
        &xml[..start],
        &xml[start..end],
        &xml[end..]
    );
    let boxed = DocxDocument::open(
        crate::glass_docx::package::save_patched(
            doc.source_bytes(),
            &[(MAIN.to_string(), Some(boxed.into_bytes()))].into(),
        )
        .unwrap(),
    )
    .unwrap();
    let read = placements(&boxed);
    assert!(read[0].parent_paragraph_id.is_some());
    let error = run(
        &boxed,
        vec![properties(&read[0], Some((720, 720)), None, None)],
        false,
    )
    .unwrap_err();
    assert!(error.contains("not in text boxes or notes"), "{error}");
}

/// `doc` with its main document part replaced by `xml`.
fn with_main(doc: &DocxDocument, xml: String) -> DocxDocument {
    DocxDocument::open(
        crate::glass_docx::package::save_patched(
            doc.source_bytes(),
            &[(MAIN.to_string(), Some(xml.into_bytes()))].into(),
        )
        .unwrap(),
    )
    .unwrap()
}

/// The drawings corpus with `from` replaced by `to`, once.
fn drawings_with(from: &str, to: &str) -> DocxDocument {
    let doc = drawings();
    let xml = doc.package().unwrap().xml(MAIN).unwrap().to_string();
    assert!(xml.contains(from), "{from} is not in the fixture");
    with_main(&doc, xml.replacen(from, to, 1))
}

/// The drawing element of placement `index` in the main part.
fn frame(doc: &DocxDocument, index: usize) -> String {
    let package = doc.package().unwrap();
    let (_, spans) = super::image_placements::placements_in(&package, doc.descriptor()).unwrap();
    package.xml(MAIN).unwrap()[spans[index].start..spans[index].end].to_string()
}

fn replace(placement: &DocxImagePlacement, image: DocxImageSpec) -> DocxOperation {
    DocxOperation::ReplaceImage {
        anchor: placement.anchor.clone(),
        image,
        placement_index: Some(placement.placement_index),
    }
}

const LOCAL_DPI: &str = r#"<a:ext uri="{28A0092B-C50C-407E-A947-70E740481C1C}"><a14:useLocalDpi xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main" val="0"/></a:ext>"#;
const SVG: &str = r#"<a:ext uri="{96DAC541-7B7A-43D3-8B79-37D633B846F1}"><asvg:svgBlip xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main" r:embed="rId11"/></a:ext>"#;
const EFFECT: &str = r#"<a:ext uri="{BEBA8EAE-BF5A-486C-A8C5-ECC9F3942E4B}"><a14:imgProps xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"><a14:imgLayer r:embed="rId9"><a14:imgEffect><a14:artisticPencilSketch/></a14:imgEffect></a14:imgLayer></a14:imgProps></a:ext>"#;

#[test]
fn a_replacement_drops_the_old_pictures_svg_and_effect_layers() {
    // Word 2016+ saves an SVG picture as a PNG a:blip carrying the SVG in
    // an extension, and draws the SVG; an artistic effect keeps its source
    // image the same way. Either left behind shows the OLD picture.
    let doc = drawings();
    let xml = doc.package().unwrap().xml(MAIN).unwrap().to_string();
    let xml = xml
        .replacen(
            r#"<a:blip r:embed="rId10"/>"#,
            &format!(r#"<a:blip r:embed="rId10"><a:extLst>{LOCAL_DPI}{SVG}</a:extLst></a:blip>"#),
            1,
        )
        .replacen(
            r#"<a:blip r:embed="rId11"/>"#,
            &format!(r#"<a:blip r:embed="rId11"><a:extLst>{EFFECT}</a:extLst></a:blip>"#),
            1,
        );
    let doc = with_main(&doc, xml);
    let read = placements(&doc);
    let (edited, receipt) = run(
        &doc,
        vec![
            replace(&read[1], png(1440, 720, "Blue bars")),
            replace(&read[2], png(1440, 720, "Red bars")),
        ],
        false,
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    assert!(receipt.steps[0].warnings[0].contains("SVG version"));
    assert!(receipt.steps[1].warnings[0].contains("artistic-effect layer"));
    let edited = DocxDocument::open(edited.source_bytes().to_vec()).unwrap();
    let svg = frame(&edited, 1);
    assert!(!svg.contains("svgBlip"), "{svg}");
    assert!(
        svg.contains(&format!("<a:extLst>{LOCAL_DPI}</a:extLst></a:blip>")),
        "an extension naming no image stays: {svg}"
    );
    let effect = frame(&edited, 2);
    assert!(
        !effect.contains("imgLayer") && !effect.contains("extLst"),
        "{effect}"
    );
}

#[test]
fn a_linked_picture_is_refused_by_name() {
    for (from, to) in [
        (r#"r:embed="rId10""#, r#"r:link="rId10""#),
        (r#"r:embed="rId10""#, r#"r:embed="rId10" r:link="rId9""#),
    ] {
        let doc = drawings_with(from, to);
        let error = run(
            &doc,
            vec![replace(&placements(&doc)[1], png(1440, 720, "Blue bars"))],
            false,
        )
        .unwrap_err();
        assert!(
            error.contains("linked to an image file (r:link)"),
            "{error}"
        );
    }
}

#[test]
fn a_replacement_drops_the_old_images_crop() {
    let doc = drawings_with(
        r#"<a:blip r:embed="rId10"/>"#,
        r#"<a:blip r:embed="rId10"/><a:srcRect l="10000" r="5000"/>"#,
    );
    assert!(frame(&doc, 1).contains("srcRect"));
    let edited = apply(
        &doc,
        vec![replace(&placements(&doc)[1], png(1440, 720, "Blue bars"))],
    );
    let swapped = frame(&edited, 1);
    assert!(!swapped.contains("srcRect"), "{swapped}");
    assert!(swapped.contains("<a:stretch><a:fillRect/></a:stretch>"));
}

#[test]
fn a_paragraphs_second_picture_is_edited_and_checked_as_its_own() {
    // Two pictures share one paragraph; each step's receipt reads its own.
    let doc = drawings();
    let xml = doc.package().unwrap().xml(MAIN).unwrap().to_string();
    let start = xml.find("<w:r><w:drawing><wp:inline").unwrap();
    let end = start + xml[start..].find("</w:r>").unwrap() + "</w:r>".len();
    let second = xml[start..end].replace(r#"<wp:docPr id="1" "#, r#"<wp:docPr id="99" "#);
    let doc = with_main(&doc, format!("{}{second}{}", &xml[..end], &xml[end..]));
    let read = placements(&doc);
    assert_eq!(read.len(), 4);
    assert_eq!(read[0].paragraph_ordinal, read[1].paragraph_ordinal);
    let (edited, receipt) = run(
        &doc,
        vec![
            properties(&read[1], Some((1440, 720)), Some("Second"), None),
            properties(&read[0], Some((720, 360)), None, None),
        ],
        false,
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    assert!(receipt.steps[0]
        .detail
        .starts_with("picture 1 of paragraph"));
    let edited = DocxDocument::open(edited.source_bytes().to_vec()).unwrap();
    let after = placements(&edited);
    let size = |placement: &DocxImagePlacement| {
        let size = placement.geometry.edit_size_twips.clone().unwrap();
        (size.width_twips, size.height_twips)
    };
    assert_eq!(
        (size(&after[0]), after[0].alt_text.as_deref()),
        ((720, 360), None)
    );
    assert_eq!(
        (size(&after[1]), after[1].alt_text.as_deref()),
        ((1440, 720), Some("Second"))
    );
    // A promise aimed at the paragraph's other picture fails.
    let paragraph = edited
        .descriptor()
        .paragraphs
        .iter()
        .position(|paragraph| paragraph.anchor == after[0].anchor)
        .unwrap();
    let mut expectation = super::ImageExpectation {
        part_ordinal: paragraph,
        within: 0,
        kind: after[1].kind.clone(),
        size: Some(DocxImageSizeTwips {
            width_twips: 1440,
            height_twips: 720,
        }),
        alt_text: Some("Second".into()),
        offset: None,
        media: None,
        full_text: String::new(),
        tracked: None,
    };
    let package = edited.package();
    let (verified, _, detail) = super::check(&expectation, edited.descriptor(), &package, MAIN);
    assert!(!verified, "{detail}");
    expectation.within = 1;
    let (verified, _, detail) = super::check(&expectation, edited.descriptor(), &package, MAIN);
    assert!(verified, "{detail}");
}

#[test]
fn alt_text_clears_a_decorative_mark_and_says_so() {
    // Word's Mark as decorative makes readers skip the alt text.
    let doc = drawings_with(
        r#"<wp:docPr id="1" name="Picture 1"/>"#,
        r#"<wp:docPr id="1" name="Picture 1"><a:extLst><a:ext uri="{C183D7F6-B498-43B3-948B-1728B52AA6E4}"><adec:decorative xmlns:adec="http://schemas.microsoft.com/office/drawing/2017/decorative" val="1"/></a:ext></a:extLst></wp:docPr>"#,
    );
    let (edited, receipt) = run(
        &doc,
        vec![properties(
            &placements(&doc)[0],
            None,
            Some("A chart"),
            None,
        )],
        false,
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    assert!(receipt.steps[0].warnings[0].contains("Mark as decorative"));
    let edited = DocxDocument::open(edited.source_bytes().to_vec()).unwrap();
    let described = frame(&edited, 0);
    assert!(!described.contains("decorative"), "{described}");
    assert!(described.contains(r#"<wp:docPr id="1" name="Picture 1" descr="A chart"></wp:docPr>"#));
}

#[test]
fn alt_text_with_an_apostrophe_survives_a_single_quoted_attribute() {
    let doc = drawings_with(
        r#"<wp:docPr id="10" name="Picture 10" descr="Green square placed by offset"/>"#,
        r#"<wp:docPr id='10' name='Picture 10' descr='Green square placed by offset'/>"#,
    );
    let edited = apply(
        &doc,
        vec![properties(
            &placements(&doc)[1],
            None,
            Some("Fund's \"logo\""),
            None,
        )],
    );
    assert_eq!(
        placements(&edited)[1].alt_text.as_deref(),
        Some("Fund's \"logo\"")
    );
}

#[test]
fn a_tracked_swaps_check_fails_when_its_insertion_is_not_the_authors() {
    // The swapped picture reads as written either way; only the attribution
    // tells a kept promise from a broken one.
    let doc = drawings();
    let floating = placements(&doc)[1].clone();
    let (swapped, receipt) =
        run(&doc, vec![replace(&floating, png(1440, 720, "New"))], true).unwrap();
    assert!(receipt.verification.passed, "{:#?}", receipt.verification);
    let new_frame = frame(&swapped, floating.placement_index);
    let at = new_frame.find(r#"r:embed=""#).unwrap() + r#"r:embed=""#.len();
    let relation = new_frame[at..at + new_frame[at..].find('"').unwrap()].to_string();
    let paragraph = &swapped.descriptor().paragraphs[floating.paragraph_ordinal];
    let promise = |author: &str| super::ImageExpectation {
        part_ordinal: floating.paragraph_ordinal,
        within: placements(&swapped)
            .iter()
            .filter(|placement| {
                placement.paragraph_ordinal == floating.paragraph_ordinal
                    && placement.placement_index < floating.placement_index
            })
            .count(),
        kind: floating.kind.clone(),
        size: None,
        alt_text: None,
        offset: None,
        media: None,
        full_text: paragraph.runs.iter().map(|run| run.text.as_str()).collect(),
        tracked: Some(super::Attribution {
            author: author.into(),
            relation: relation.clone(),
            deleted: None,
            mark_inserted: false,
        }),
    };
    let package = swapped.package();
    let (kept, _, detail) = super::check(&promise("Author"), swapped.descriptor(), &package, MAIN);
    assert!(kept, "{detail}");
    let (kept, _, detail) = super::check(&promise("Editor"), swapped.descriptor(), &package, MAIN);
    assert!(!kept, "{detail}");
    assert!(detail.contains("not an insertion by Editor"), "{detail}");
}
