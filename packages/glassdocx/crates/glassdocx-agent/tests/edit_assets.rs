use glassdocx_agent::*;
use glassdocx_core::*;
use serde_json::{json, Value};
use std::io::{Cursor, Read};

fn part(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut content = Vec::new();
    zip.by_name(name)
        .unwrap()
        .read_to_end(&mut content)
        .unwrap();
    content
}

fn png() -> Vec<u8> {
    vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1, 5,
        1, 1, 39, 24, 227, 102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ]
}

#[derive(Default)]
struct Host {
    authorized: Vec<DocxToolIntent>,
    reads: Vec<(String, usize)>,
    bytes: Option<Vec<u8>>,
    deny_assets: bool,
    output: Vec<u8>,
}
impl DocxToolHost for Host {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        self.authorized.push(intent.clone());
        if self.deny_assets && !intent.asset_sources.is_empty() {
            Err("Image source denied".into())
        } else {
            Ok(())
        }
    }
    fn resolve_source(&mut self, _: &str) -> Result<Vec<u8>, String> {
        Err("No document source".into())
    }
    fn resolve_asset(&mut self, reference: &str, maximum: usize) -> Result<Vec<u8>, String> {
        assert!(self
            .authorized
            .last()
            .unwrap()
            .asset_sources
            .iter()
            .any(|s| s == reference));
        self.reads.push((reference.into(), maximum));
        self.bytes.clone().ok_or_else(|| "Asset unavailable".into())
    }
    fn write_output(
        &mut self,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<DocxOutputRef, String> {
        self.output = bytes.to_vec();
        Ok(DocxOutputRef {
            reference: intent.destination.clone().unwrap(),
            revision: DocxRevision::of(bytes),
        })
    }
    fn record_trace(&mut self, _: &DocxToolTrace) -> Result<(), String> {
        Ok(())
    }
}

fn open(server: &mut DocxToolServer<Host>) -> Value {
    server.call("open_docx", json!({"create":{"paragraphs":[{"text":"Surviving lead"},{"text":"Old chart caption"}]}})).unwrap()
}
fn image() -> Value {
    json!({"op":"insert_image_from_asset","source_ref":"chart.png","format":"png",
        "width_twips":1440,"height_twips":720,"alt_text":"Updated financial chart"})
}
fn request(opened: &Value, edits: Vec<Value>) -> Value {
    json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":edits}})
}
fn inspect(server: &mut DocxToolServer<Host>, doc: &Value, kind: &str) -> Value {
    server
        .call(
            "inspect_docx",
            json!({"docx_id":doc["docx_id"],"revision":doc["revision"],"query":{"kind":kind}}),
        )
        .unwrap()
}

#[test]
fn asset_insert_and_replacement_replay_owned_bytes_without_reading_the_file_again() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let input = request(&opened, vec![image()]);
    let intent = server.intent_for("apply_docx_edits", &input).unwrap();
    assert_eq!(intent.asset_sources, ["chart.png"]);
    assert!(server.host().reads.is_empty());
    let inserted = server.call("apply_docx_edits", input).unwrap();
    assert_eq!(inserted["edit_assets"][0]["edit_index"], 0);
    assert_eq!(inserted["edit_assets"][0]["byte_count"], png().len());
    assert_eq!(
        inserted["edit_assets"][0]["sha256"].as_str().unwrap().len(),
        64
    );
    assert_eq!(
        inspect(&mut server, &inserted, "images")["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let paragraphs = inspect(&mut server, &inserted, "paragraphs");
    let old_image = &paragraphs["items"][2]["anchor"];
    let mut replacement = image();
    replacement["after"] = paragraphs["items"][0]["anchor"].clone();
    replacement["alt_text"] = json!("Replacement chart");
    let updated = server
        .call(
            "apply_docx_edits",
            request(
                &inserted,
                vec![
                    json!({"op":"delete_paragraph","anchor":old_image}),
                    replacement,
                ],
            ),
        )
        .unwrap();
    assert_eq!(updated["edit_assets"][0]["edit_index"], 1);
    // Image inspection is the retained media-part catalog: deleting a drawing
    // does not destroy the original opaque media part. Check active markup below.
    assert_eq!(
        inspect(&mut server, &updated, "images")["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Independent verification and save replay the hydrated transaction, not a changed file.
    server.host_mut().bytes = None;
    let verify = server
        .call(
            "verify_docx_edits",
            json!({"docx_id":updated["docx_id"],"revision":updated["revision"]}),
        )
        .unwrap();
    assert_eq!(verify["semantic_verified"], true);
    server.call("save_docx", json!({"docx_id":updated["docx_id"],"revision":updated["revision"],"destination":"updated.docx"})).unwrap();
    let document = DocxDocument::open(server.host().output.clone()).unwrap();
    assert_eq!(document.descriptor().images.len(), 2);
    let bytes = &server.host().output;
    let body = String::from_utf8(part(bytes, "word/document.xml")).unwrap();
    assert_eq!(body.matches("<w:drawing>").count(), 1);
    assert!(body.contains("descr=\"Replacement chart\""));
    assert!(!body.contains("descr=\"Updated financial chart\""));
    assert_eq!(part(bytes, "word/media/image2.png"), png());
    assert_eq!(part(bytes, "word/media/image1.png"), png());
    assert_eq!(server.host().reads.len(), 2);
}

#[test]
fn denied_missing_corrupt_and_wrong_format_assets_leave_mixed_batches_unchanged() {
    for (deny, bytes, format) in [
        (true, Some(png()), "png"),
        (false, None, "png"),
        (false, Some(vec![137, 80, 78, 71]), "png"),
        (false, Some(png()), "jpeg"),
    ] {
        let mut server = DocxToolServer::new(
            Host {
                bytes,
                deny_assets: deny,
                ..Default::default()
            },
            Default::default(),
        );
        let opened = open(&mut server);
        let paragraphs = inspect(&mut server, &opened, "paragraphs");
        let mut image = image();
        image["format"] = json!(format);
        let input = request(
            &opened,
            vec![
                json!({"op":"delete_paragraph","anchor":paragraphs["items"][1]["anchor"]}),
                image,
            ],
        );
        assert!(server.call("apply_docx_edits", input).is_err());
        assert_eq!(
            inspect(&mut server, &opened, "paragraphs")["items"],
            paragraphs["items"]
        );
        assert_eq!(inspect(&mut server, &opened, "images")["total"], 0);
        assert!(server.host().output.is_empty());
        if deny {
            assert!(server.host().reads.is_empty());
        }
    }
}

#[test]
fn asset_admission_bounds_hold_even_if_host_returns_too_many_bytes() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(vec![0; MAX_CREATE_IMAGE_BYTES + 1]),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let too_many = request(&opened, vec![image(); MAX_CREATE_IMAGES + 1]);
    assert!(server.intent_for("apply_docx_edits", &too_many).is_err());
    assert!(server.call("apply_docx_edits", too_many).is_err());
    assert!(server.host().reads.is_empty());
    assert_eq!(
        server
            .call("apply_docx_edits", request(&opened, vec![image()]))
            .unwrap_err()
            .code,
        GlassDocxErrorCode::ResourceLimit
    );
    assert_eq!(server.host().reads[0].1, MAX_CREATE_IMAGE_BYTES);
    server.host_mut().bytes = Some(vec![0; MAX_CREATE_IMAGE_BYTES]);
    server.host_mut().reads.clear();
    assert_eq!(
        server
            .call("apply_docx_edits", request(&opened, vec![image(); 5]))
            .unwrap_err()
            .code,
        GlassDocxErrorCode::ResourceLimit
    );
    assert_eq!(server.host().reads.len(), 4);
    assert_eq!(inspect(&mut server, &opened, "images")["total"], 0);
}

#[test]
fn inline_byte_insert_remains_compatible_and_asset_fields_fail_closed() {
    let mut server = DocxToolServer::new(Host::default(), Default::default());
    let opened = open(&mut server);
    let inline = json!({"op":"insert_image","image":{"bytes":png(),"format":"png",
        "width_twips":1440,"height_twips":720,"alt_text":"Legacy inline image"}});
    let applied = server
        .call("apply_docx_edits", request(&opened, vec![inline]))
        .unwrap();
    assert_eq!(applied["edit_assets"], json!([]));
    assert_eq!(inspect(&mut server, &applied, "images")["total"], 1);
    assert!(server.host().reads.is_empty());
    for edit in [
        {
            let mut v = image();
            v["bytes"] = json!([137, 80, 78, 71]);
            v
        },
        {
            let mut v = image();
            v["source_ref"] = json!("");
            v
        },
        {
            let mut v = image();
            v["source_ref"] = json!("   ");
            v
        },
        {
            let mut v = image();
            v["width_twips"] = json!(0);
            v
        },
    ] {
        assert!(server
            .intent_for("apply_docx_edits", &request(&applied, vec![edit.clone()]))
            .is_err());
        assert!(server
            .call("apply_docx_edits", request(&applied, vec![edit]))
            .is_err());
    }
    assert!(server.host().reads.is_empty());
}

/// "Revenue grew 12%", its chart paragraph, then "Outlook".
fn open_chart(server: &mut DocxToolServer<Host>) -> Value {
    server
        .call(
            "open_docx",
            json!({"create":{"paragraphs":[{"text":"Revenue grew 12%"},{"text":"Outlook"}]},
                "create_assets":[{"placement":{"kind":"body","after_paragraph":0},
                    "source_ref":"chart.png","format":"png","width_twips":1440,
                    "height_twips":1440,"alt_text":"Old chart"}]}),
        )
        .unwrap()
}
fn texts(server: &mut DocxToolServer<Host>, doc: &Value) -> Vec<Value> {
    inspect(server, doc, "paragraphs")["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|paragraph| paragraph["text"].clone())
        .collect()
}

#[test]
fn replacement_swaps_only_an_image_only_paragraphs_picture() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open_chart(&mut server);
    let chart = inspect(&mut server, &opened, "image_placements")["items"][0].clone();
    assert_eq!(chart["paragraph_image_only"], true);
    let replace = json!({"op":"replace_image_from_asset","anchor":chart["anchor"],
        "source_ref":"chart.png","format":"png","width_twips":720,"height_twips":720,
        "alt_text":"New chart"});
    let replaced = server
        .call("apply_docx_edits", request(&opened, vec![replace.clone()]))
        .unwrap();
    assert_eq!(replaced["edit_assets"][0]["edit_index"], 0);
    let after = inspect(&mut server, &replaced, "image_placements");
    assert_eq!(after["total"], 1);
    assert_eq!(after["items"][0]["alt_text"], "New chart");
    assert_eq!(
        after["items"][0]["geometry"]["edit_size_twips"],
        json!({"width_twips":720,"height_twips":720})
    );
    assert_eq!(
        texts(&mut server, &replaced),
        [json!("Revenue grew 12%"), json!(""), json!("Outlook")]
    );
    server.call("save_docx", json!({"docx_id":replaced["docx_id"],"revision":replaced["revision"],"destination":"replaced.docx"})).unwrap();
    let saved = DocxDocument::open(server.host().output.clone()).unwrap();
    let placements = saved.image_placements().unwrap().placements;
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].alt_text.as_deref(), Some("New chart"));
    assert_eq!(saved.descriptor().paragraphs[0].text, "Revenue grew 12%");

    // Backspace at the chart joins it onto the sentence: one paragraph
    // now reads text and shows the chart, so replacement must refuse.
    let second = open_chart(&mut server);
    let paragraphs = inspect(&mut server, &second, "paragraphs");
    let joined = server
        .call(
            "apply_docx_edits",
            request(
                &second,
                vec![json!({"op":"join_paragraph","anchor":paragraphs["items"][1]["anchor"]})],
            ),
        )
        .unwrap();
    let mixed = inspect(&mut server, &joined, "image_placements")["items"][0].clone();
    assert_eq!(mixed["paragraph_image_only"], false);
    let mut refused = replace;
    refused["anchor"] = mixed["anchor"].clone();
    let error = server
        .call("apply_docx_edits", request(&joined, vec![refused.clone()]))
        .unwrap_err();
    assert!(error.message.contains("paragraph_image_only"), "{error:?}");
    assert_eq!(
        texts(&mut server, &joined),
        [json!("Revenue grew 12%"), json!("Outlook")]
    );
    assert_eq!(
        inspect(&mut server, &joined, "image_placements")["items"][0]["alt_text"],
        "Old chart"
    );

    // Named by placement_index, the same mixed paragraph's picture is swapped
    // and its text stays.
    let mut indexed = refused;
    indexed["placement_index"] = mixed["placement_index"].clone();
    let swapped = server
        .call("apply_docx_edits", request(&joined, vec![indexed]))
        .unwrap();
    assert_eq!(swapped["receipt"]["verification"]["passed"], true);
    assert_eq!(
        texts(&mut server, &swapped),
        [json!("Revenue grew 12%"), json!("Outlook")]
    );
    let placement = inspect(&mut server, &swapped, "image_placements")["items"][0].clone();
    assert_eq!(placement["alt_text"], "New chart");
    assert_eq!(placement["paragraph_image_only"], false);
}

#[test]
fn asset_edits_size_from_pixels_only_when_both_twips_are_omitted() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let mut natural = image();
    for field in ["width_twips", "height_twips"] {
        natural.as_object_mut().unwrap().remove(field);
    }
    let applied = server
        .call("apply_docx_edits", request(&opened, vec![natural.clone()]))
        .unwrap();
    let fitted = DocxImageSpec::fitted(png(), "Updated financial chart".into()).unwrap();
    assert_eq!(
        inspect(&mut server, &applied, "image_placements")["items"][0]["geometry"]
            ["edit_size_twips"],
        json!({"width_twips":fitted.width_twips,"height_twips":fitted.height_twips})
    );
    // One dimension without the other is refused before any file is read.
    server.host_mut().reads.clear();
    for field in ["width_twips", "height_twips"] {
        let mut half = image();
        half.as_object_mut().unwrap().remove(field);
        let input = request(&applied, vec![half]);
        assert!(server.intent_for("apply_docx_edits", &input).is_err());
        assert!(server.call("apply_docx_edits", input).is_err());
    }
    assert!(server.host().reads.is_empty());
}

#[test]
fn asset_transactions_carry_author_date_and_tracking_into_the_saved_document() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let paragraphs = inspect(&mut server, &opened, "paragraphs");
    // Untracked, beside an asset: the comment keeps the envelope's author/date.
    let mut input = request(
        &opened,
        vec![
            image(),
            json!({"op":"add_comment","anchor":paragraphs["items"][1]["anchor"],"text":"Check the chart"}),
        ],
    );
    input["transaction"]["author"] = json!("Analyst");
    input["transaction"]["date"] = json!("2026-09-23T00:00:00Z");
    let applied = server.call("apply_docx_edits", input).unwrap();
    // Tracked, through the same asset-capable envelope: the change is marked.
    let paragraphs = inspect(&mut server, &applied, "paragraphs");
    let mut tracked = request(
        &applied,
        vec![
            json!({"op":"set_paragraph_text","anchor":paragraphs["items"][0]["anchor"],"text":"Revised lead"}),
        ],
    );
    tracked["transaction"]["track_changes"] = json!(true);
    tracked["transaction"]["author"] = json!("Reviewer");
    tracked["transaction"]["date"] = json!("2026-09-24T00:00:00Z");
    let revised = server.call("apply_docx_edits", tracked).unwrap();
    server.call("save_docx", json!({"docx_id":revised["docx_id"],"revision":revised["revision"],"destination":"reviewed.docx"})).unwrap();
    let saved = DocxDocument::open(server.host().output.clone()).unwrap();
    let comment = &saved.descriptor().comments[0];
    assert_eq!(comment.author.as_deref(), Some("Analyst"));
    assert_eq!(comment.date.as_deref(), Some("2026-09-23T00:00:00Z"));
    assert!(saved
        .descriptor()
        .paragraphs
        .iter()
        .flat_map(|paragraph| &paragraph.runs)
        .filter_map(|run| run.change.as_ref())
        .any(|change| change.kind == DocxChangeKind::Inserted
            && change.author.as_deref() == Some("Reviewer")
            && change.date.as_deref() == Some("2026-09-24T00:00:00Z")));
}

#[test]
fn a_tracked_asset_picture_is_the_authors_insertion() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let mut input = request(&opened, vec![image()]);
    input["transaction"]["track_changes"] = json!(true);
    input["transaction"]["author"] = json!("Reviewer");
    let applied = server.call("apply_docx_edits", input).unwrap();
    let step = &applied["receipt"]["steps"][0];
    assert_eq!(step["tracked"], true);
    assert!(
        step["detail"]
            .as_str()
            .unwrap()
            .contains("paragraph and picture inserted by Reviewer"),
        "{step}"
    );
    assert_eq!(inspect(&mut server, &applied, "images")["total"], 1);
    let changes = inspect(&mut server, &applied, "tracked_changes");
    assert_eq!(changes["total"], 2);
    assert!(changes["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|change| change["author"] == "Reviewer"));
}

#[test]
fn a_header_logo_from_an_asset_keeps_the_text_and_refuses_a_page_tall_size_unread() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let text = json!({"op":"set_header_footer","kind":"header","lines":["Acme","Board pack"]});
    let texted = server
        .call("apply_docx_edits", request(&opened, vec![text]))
        .unwrap();
    let logo = json!({"op":"set_header_footer_image_from_asset","kind":"header","source_ref":"logo.png",
        "format":"png","alt_text":"Acme logo"});
    let tall = json!({"op":"set_header_footer_image_from_asset","kind":"header","source_ref":"logo.png",
        "format":"png","width_twips":1440,"height_twips":2880,"alt_text":"Acme logo"});
    assert!(server
        .call("apply_docx_edits", request(&texted, vec![tall]))
        .is_err());
    assert!(server.host().reads.is_empty());
    let logoed = server
        .call("apply_docx_edits", request(&texted, vec![logo]))
        .unwrap();
    assert_eq!(logoed["edit_assets"][0]["edit_index"], 0);
    server.call("save_docx", json!({"docx_id":logoed["docx_id"],"revision":logoed["revision"],"destination":"logo.docx"})).unwrap();
    let header = String::from_utf8(part(&server.host().output, "word/header1.xml")).unwrap();
    assert!(header.contains("descr=\"Acme logo\""), "{header}");
    let document = DocxDocument::open(server.host().output.clone()).unwrap();
    let lines: Vec<&str> = document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/header1.xml")
        .map(|paragraph| paragraph.text.as_str())
        .collect();
    assert_eq!(lines, ["", "Acme", "Board pack"]);
}

/// A 200 x 400 pixel PNG: 3000 x 6000 twips at 96 pixels an inch.
fn tall_png() -> Vec<u8> {
    vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 200, 0, 0, 1, 144,
        1, 0, 0, 0, 0, 195, 137, 18, 29, 0, 0, 0, 33, 73, 68, 65, 84, 120, 218, 237, 193, 49, 1, 0,
        0, 0, 194, 160, 245, 79, 109, 9, 79, 160, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 190, 6, 40, 160, 0,
        1, 27, 128, 0, 17, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ]
}

#[test]
fn an_unsized_header_logo_taller_than_an_inch_is_scaled_to_an_inch_in_shape() {
    let natural = DocxImageSpec::fitted(tall_png(), "Acme logo".into()).unwrap();
    assert_eq!((natural.width_twips, natural.height_twips), (3000, 6000));
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(tall_png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let logo = json!({"op":"set_header_footer_image_from_asset","kind":"header","source_ref":"logo.png",
        "format":"png","alt_text":"Acme logo"});
    let applied = server
        .call("apply_docx_edits", request(&opened, vec![logo]))
        .unwrap();
    let placement = &inspect(&mut server, &applied, "image_placements")["items"][0];
    assert_eq!(placement["anchor"]["part"], "word/header1.xml");
    assert_eq!(
        placement["geometry"]["edit_size_twips"],
        json!({"width_twips":720,"height_twips":1440})
    );
}

/// Insert > Pictures with the caret at the start of a header line, as an
/// agent asks for it: `before` that line, unsized, so the picture is sized
/// from its pixels and scaled to a header's inch, above the line.
#[test]
fn an_unsized_asset_picture_before_a_header_line_goes_above_it_an_inch_tall() {
    let mut server = DocxToolServer::new(
        Host {
            bytes: Some(tall_png()),
            ..Default::default()
        },
        Default::default(),
    );
    let opened = open(&mut server);
    let text = json!({"op":"set_header_footer","kind":"header","text":"Acme"});
    let headed = server
        .call("apply_docx_edits", request(&opened, vec![text]))
        .unwrap();
    let paragraphs = inspect(&mut server, &headed, "paragraphs");
    let line = paragraphs["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|paragraph| paragraph["anchor"]["part"] == "word/header1.xml")
        .unwrap()["anchor"]
        .clone();
    let picture = json!({"op":"insert_image_from_asset","before":line,"source_ref":"logo.png",
        "format":"png","alt_text":"Acme logo"});
    let applied = server
        .call("apply_docx_edits", request(&headed, vec![picture]))
        .unwrap();
    let placement = &inspect(&mut server, &applied, "image_placements")["items"][0];
    assert_eq!(placement["anchor"]["part"], "word/header1.xml");
    assert_eq!(
        placement["geometry"]["edit_size_twips"],
        json!({"width_twips":720,"height_twips":1440})
    );
    let texts: Vec<Value> = inspect(&mut server, &applied, "paragraphs")["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|paragraph| paragraph["anchor"]["part"] == "word/header1.xml")
        .map(|paragraph| paragraph["text"].clone())
        .collect();
    assert_eq!(texts, [json!(""), json!("Acme")]);
}
