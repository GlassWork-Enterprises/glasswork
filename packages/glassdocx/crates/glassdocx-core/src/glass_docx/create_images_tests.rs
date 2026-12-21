use super::*;
use crate::{DocxDocument, DocxNewParagraph, DocxOperation, DocxTransaction};

fn image(format: DocxImageFormat) -> DocxImageSpec {
    let pixels =
        image::RgbImage::from_fn(3, 2, |x, y| image::Rgb([x as u8 * 60, y as u8 * 90, 140]));
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, format.decoder_format())
        .unwrap();
    DocxImageSpec {
        bytes: bytes.into_inner(),
        format,
        width_twips: 4320,
        height_twips: 2880,
        alt_text: "Portfolio <growth> & \"return\"".into(),
    }
}

fn spec() -> DocxCreateSpec {
    DocxCreateSpec {
        title: Some("Investor letter".into()),
        paragraphs: vec![
            DocxNewParagraph {
                text: "Dear partners,".into(),
                style: None,
            },
            DocxNewParagraph {
                text: "Portfolio review".into(),
                style: Some("Heading1".into()),
            },
        ],
        ..Default::default()
    }
}

#[test]
fn native_png_and_jpeg_are_exact_parts_with_stable_placement_and_relationships() {
    let mut spec = spec();
    let png = image(DocxImageFormat::Png);
    let jpeg = image(DocxImageFormat::Jpeg);
    spec.body_images = vec![
        DocxBodyImage {
            after_paragraph: 0,
            image: png.clone(),
        },
        DocxBodyImage {
            after_paragraph: 0,
            image: jpeg.clone(),
        },
    ];
    let doc = DocxDocument::create(&spec).unwrap();
    assert_eq!(
        doc.source_bytes(),
        DocxDocument::create(&spec).unwrap().source_bytes()
    );
    let package = doc.package().unwrap();
    assert_eq!(
        package.part("word/media/glassdocx-image1.png").unwrap(),
        png.bytes
    );
    assert_eq!(
        package.part("word/media/glassdocx-image2.jpeg").unwrap(),
        jpeg.bytes
    );
    let xml = package.xml("word/document.xml").unwrap();
    let greeting = xml.find("Dear partners,").unwrap();
    let first = xml.find("r:embed=\"rIdImage1\"").unwrap();
    let second = xml.find("r:embed=\"rIdImage2\"").unwrap();
    assert!(greeting < first && first < second && second < xml.find("Portfolio review").unwrap());
    assert!(xml.contains("descr=\"Portfolio &lt;growth&gt; &amp; &quot;return&quot;\""));
    assert!(xml.contains("cx=\"2743200\" cy=\"1828800\""));
    let rels = package.xml("word/_rels/document.xml.rels").unwrap();
    assert!(rels.contains("Target=\"media/glassdocx-image1.png\""));
    assert!(rels.contains("Target=\"media/glassdocx-image2.jpeg\""));
    let types = package.xml("[Content_Types].xml").unwrap();
    assert_eq!(types.matches("ContentType=\"image/png\"").count(), 1);
    assert_eq!(types.matches("ContentType=\"image/jpeg\"").count(), 1);
    assert_eq!(doc.descriptor().images.len(), 2);
    assert!(!xml.contains("titlePg"));
    assert_eq!(doc.descriptor().structure.header_count, 0);
}

#[test]
fn first_page_logo_and_text_have_separate_relationship_scope_and_reserved_space() {
    let mut spec = spec();
    let mut logo = image(DocxImageFormat::Png);
    logo.width_twips = 1440;
    logo.height_twips = 960;
    logo.alt_text = "Example Holdings cannon".into();
    spec.body_images.push(DocxBodyImage {
        after_paragraph: 1,
        image: image(DocxImageFormat::Jpeg),
    });
    spec.first_page_header = Some(DocxFirstPageHeader {
        text: Some("Example Holdings & partners".into()),
        image: Some(logo.clone()),
    });
    let doc = DocxDocument::create(&spec).unwrap();
    let package = doc.package().unwrap();
    let main = package.xml("word/document.xml").unwrap();
    assert!(main.contains("<w:headerReference w:type=\"first\" r:id=\"rIdFirstHeader\"/>"));
    assert!(main.contains("<w:titlePg/>"));
    assert!(main.contains("w:top=\"2880\""));
    assert!(!main.contains("w:type=\"default\""));
    let header = package.xml("word/header1.xml").unwrap();
    assert!(
        header.find("r:embed=\"rIdHeaderImage\"").unwrap()
            < header.find("Example Holdings &amp; partners").unwrap()
    );
    assert!(header.contains("wp:docPr id=\"2\""));
    assert!(package
        .xml("word/_rels/header1.xml.rels")
        .unwrap()
        .contains("Target=\"media/glassdocx-header.png\""));
    assert!(package.xml("word/_rels/document.xml.rels").unwrap().contains("Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\""));
    assert_eq!(
        package.part("word/media/glassdocx-header.png").unwrap(),
        logo.bytes
    );
    assert_eq!(doc.descriptor().structure.header_count, 1);
    assert_eq!(doc.descriptor().images.len(), 2);
    assert!(doc
        .descriptor()
        .paragraphs
        .iter()
        .any(|p| p.anchor.part == "word/header1.xml" && p.text == "Example Holdings & partners"));
    assert!(doc.descriptor().review_warnings.is_empty());
}

#[test]
fn created_images_and_header_survive_surgical_text_edit_and_reopen() {
    let mut spec = spec();
    spec.body_images.push(DocxBodyImage {
        after_paragraph: 0,
        image: image(DocxImageFormat::Png),
    });
    let mut logo = image(DocxImageFormat::Jpeg);
    logo.height_twips = 720;
    spec.first_page_header = Some(DocxFirstPageHeader {
        text: None,
        image: Some(logo),
    });
    let doc = DocxDocument::create(&spec).unwrap();
    let anchor = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text == "Dear partners,")
        .unwrap()
        .anchor
        .clone();
    let tx = DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: None,
        date: None,
        track_changes: false,
        edits: vec![DocxOperation::SetParagraphText {
            anchor,
            text: "Dear investors,".into(),
        }],
    };
    let (edited, receipt) = doc.apply(&tx).unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    let original = doc.package().unwrap();
    let saved = edited.package().unwrap();
    for part in original
        .part_names()
        .filter(|name| *name != "word/document.xml")
    {
        assert_eq!(original.part(part), saved.part(part), "{part}");
    }
    let reopened = DocxDocument::open(edited.source_bytes().to_vec()).unwrap();
    assert!(reopened.plain_text().contains("Dear investors,"));
    assert_eq!(reopened.descriptor().images, doc.descriptor().images);
}

#[test]
fn empty_text_header_and_out_of_range_placement_refuse() {
    let mut spec = spec();
    spec.first_page_header = Some(DocxFirstPageHeader::default());
    assert!(DocxDocument::create(&spec)
        .unwrap_err()
        .contains("nonempty"));
    spec.first_page_header = Some(DocxFirstPageHeader {
        text: Some("Header".into()),
        image: None,
    });
    let doc = DocxDocument::create(&spec).unwrap();
    assert!(doc
        .package()
        .unwrap()
        .part("word/_rels/header1.xml.rels")
        .is_none());
    spec.first_page_header.as_mut().unwrap().text = Some("one\ntwo".into());
    assert!(DocxDocument::create(&spec)
        .unwrap_err()
        .contains("line breaks"));
    spec.first_page_header = None;
    spec.body_images.push(DocxBodyImage {
        after_paragraph: 2,
        image: image(DocxImageFormat::Png),
    });
    assert!(DocxDocument::create(&spec).unwrap_err().contains("outside"));
    spec.paragraphs.clear();
    spec.body_images[0].after_paragraph = 0;
    assert!(DocxDocument::create(&spec).unwrap_err().contains("outside"));
}

#[test]
fn image_encoding_alt_text_and_display_limits_refuse_invalid_assets() {
    let valid = image(DocxImageFormat::Png);
    let mut invalid = valid.clone();
    invalid.format = DocxImageFormat::Jpeg;
    assert!(validate_image(&invalid, 12960)
        .unwrap_err()
        .contains("format"));
    invalid = valid.clone();
    invalid.bytes.truncate(35);
    assert!(validate_image(&invalid, 12960).is_err());
    for alt in [String::new(), "bad\0text".into(), "x".repeat(2049)] {
        invalid = valid.clone();
        invalid.alt_text = alt;
        assert!(validate_image(&invalid, 12960)
            .unwrap_err()
            .contains("alt_text"));
    }
    for (width, height) in [(0, 100), (9361, 100), (100, 0), (100, u32::MAX)] {
        invalid = valid.clone();
        invalid.width_twips = width;
        invalid.height_twips = height;
        assert!(validate_image(&invalid, 12960)
            .unwrap_err()
            .contains("dimensions"));
    }
    let mut spec = spec();
    spec.first_page_header = Some(DocxFirstPageHeader {
        text: None,
        image: Some(valid.clone()),
    });
    assert!(DocxDocument::create(&spec)
        .unwrap_err()
        .contains("height 1..=1440"));
    spec.first_page_header = Some(DocxFirstPageHeader {
        text: Some("Header".into()),
        image: None,
    });
    invalid = valid;
    invalid.height_twips = 12500;
    spec.body_images.push(DocxBodyImage {
        after_paragraph: 0,
        image: invalid,
    });
    assert!(DocxDocument::create(&spec)
        .unwrap_err()
        .contains("fit the document"));
}

#[test]
fn image_count_and_encoded_bytes_are_bounded_before_decode() {
    let mut spec = spec();
    let valid = image(DocxImageFormat::Png);
    spec.body_images = vec![
        DocxBodyImage {
            after_paragraph: 0,
            image: valid
        };
        17
    ];
    assert!(DocxDocument::create(&spec)
        .unwrap_err()
        .contains("at most 16"));
    spec.body_images.truncate(1);
    spec.body_images[0].image.bytes = vec![0; MAX_CREATE_IMAGE_BYTES + 1];
    assert!(DocxDocument::create(&spec).unwrap_err().contains("8 MiB"));
    spec.body_images[0].image.bytes.pop();
    spec.body_images = vec![spec.body_images[0].clone(); 5];
    assert!(DocxDocument::create(&spec).unwrap_err().contains("32 MiB"));
}

fn set_png_dimensions(bytes: &mut [u8], width: u32, height: u32) {
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let mut crc = !0u32;
    for byte in &bytes[12..29] {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320u32.wrapping_mul(crc & 1));
        }
    }
    bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
}

#[test]
fn huge_raster_dimensions_refuse_before_raster_decode() {
    for (width, height) in [(10001, 1), (6000, 5000), (u32::MAX, u32::MAX)] {
        let mut invalid = image(DocxImageFormat::Png);
        set_png_dimensions(&mut invalid.bytes, width, height);
        assert!(validate_image(&invalid, 12960).is_err(), "{width}x{height}");
    }
}

#[test]
fn public_create_json_round_trips_owned_images_and_rejects_image_paths() {
    let mut spec = spec();
    spec.body_images.push(DocxBodyImage {
        after_paragraph: 1,
        image: image(DocxImageFormat::Png),
    });
    let json = serde_json::to_value(&spec).unwrap();
    assert_eq!(json["body_images"][0]["image"]["format"], "png");
    assert_eq!(
        serde_json::from_value::<DocxCreateSpec>(json).unwrap(),
        spec
    );
    let path_input = serde_json::json!({"bytes":[],"format":"png","width_twips":100,"height_twips":100,"alt_text":"Image","path":"secret.png"});
    assert!(serde_json::from_value::<DocxImageSpec>(path_input).is_err());
}

#[test]
fn a_fitted_image_keeps_its_shape_and_never_exceeds_the_text_column() {
    let encode = |width: u32, height: u32| {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::new(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    // 200 x 100 px at 96 dpi is 3000 x 1500 twips: small enough to keep.
    let small = DocxImageSpec::fitted(encode(200, 100), "small".into()).unwrap();
    assert_eq!((small.width_twips, small.height_twips), (3000, 1500));
    assert_eq!(small.format, DocxImageFormat::Png);
    // 2000 x 500 px would be 30000 twips wide: scaled to the column, 4:1 kept.
    let wide = DocxImageSpec::fitted(encode(2000, 500), "wide".into()).unwrap();
    assert_eq!((wide.width_twips, wide.height_twips), (9360, 2340));
    // Tall: bounded by the page height instead.
    let tall = DocxImageSpec::fitted(encode(100, 4000), "tall".into()).unwrap();
    assert_eq!(tall.height_twips, MAX_CREATE_IMAGE_HEIGHT_TWIPS);
    assert!(DocxImageSpec::fitted(b"GIF89a".to_vec(), "gif".into())
        .unwrap_err()
        .contains("PNG and JPEG"));
}

#[test]
fn a_replacing_image_keeps_the_width_and_takes_its_own_shape() {
    let encode = |width: u32, height: u32| {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::new(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    // Aspect: a 2:1 image in a 4000-twip frame is 4000 x 2000, whatever
    // its pixel count — the frame, not 96 dpi, sets the size.
    let wide = DocxImageSpec::fitted_within(encode(200, 100), "wide".into(), 4000).unwrap();
    assert_eq!((wide.width_twips, wide.height_twips), (4000, 2000));
    let small = DocxImageSpec::fitted_within(encode(8, 4), "small".into(), 4000).unwrap();
    assert_eq!((small.width_twips, small.height_twips), (4000, 2000));
    assert_eq!(small.format, DocxImageFormat::Png);
    // Clamping: 1:10 at 4000 wide would be 40000 tall; scaled to the page
    // height with its shape kept.
    let tall = DocxImageSpec::fitted_within(encode(100, 1000), "tall".into(), 4000).unwrap();
    assert_eq!(
        (tall.width_twips, tall.height_twips),
        (1296, MAX_CREATE_IMAGE_HEIGHT_TWIPS)
    );
    // A frame wider than the text column is held to the column.
    let column = DocxImageSpec::fitted_within(encode(200, 100), "col".into(), 20000).unwrap();
    assert_eq!((column.width_twips, column.height_twips), (9360, 4680));
    // Whatever it returns is a spec replace_image accepts.
    for spec in [&wide, &tall, &column] {
        validate_image(spec, MAX_CREATE_IMAGE_HEIGHT_TWIPS).unwrap();
    }
    // Zero-size input: a frame with no width, and an image with no pixels.
    assert!(
        DocxImageSpec::fitted_within(encode(200, 100), "none".into(), 0)
            .unwrap_err()
            .contains("no width")
    );
    let mut empty = encode(4, 4);
    set_png_dimensions(&mut empty, 0, 4);
    assert!(DocxImageSpec::fitted_within(empty, "empty".into(), 4000).is_err());
    assert!(
        DocxImageSpec::fitted_within(b"GIF89a".to_vec(), "gif".into(), 4000)
            .unwrap_err()
            .contains("PNG and JPEG")
    );
}

#[test]
fn a_header_logo_is_scaled_to_the_header_height_with_its_shape_kept() {
    let encode = |width: u32, height: u32| {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::new(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    // 240 x 80 px is 3600 x 1200 twips: under an inch tall, unchanged.
    let short = DocxImageSpec::fitted(encode(240, 80), "short".into())
        .unwrap()
        .within_header();
    assert_eq!((short.width_twips, short.height_twips), (3600, 1200));
    // 200 x 400 px is 3000 x 6000 twips: an inch tall at 1:2.
    let tall = DocxImageSpec::fitted(encode(200, 400), "tall".into())
        .unwrap()
        .within_header();
    assert_eq!(
        (tall.width_twips, tall.height_twips),
        (720, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS)
    );
    assert_eq!(tall.alt_text, "tall");
    // Whatever it returns is a logo set_header_footer_image accepts.
    for spec in [&short, &tall] {
        validate_image(spec, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS).unwrap();
    }
}
