use glassdocx_agent::*;
use glassdocx_core::*;
use serde_json::{json, Value};

fn png() -> Vec<u8> {
    vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1, 5,
        1, 1, 39, 24, 227, 102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ]
}

#[derive(Default)]
struct Host {
    intents: Vec<DocxToolIntent>,
    asset: Option<Vec<u8>>,
    asset_reads: usize,
    output: Vec<u8>,
}

impl DocxToolHost for Host {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        self.intents.push(intent.clone());
        Ok(())
    }

    fn resolve_source(&mut self, _: &str) -> Result<Vec<u8>, String> {
        Err("No document source".into())
    }

    fn resolve_asset(&mut self, reference: &str, maximum: usize) -> Result<Vec<u8>, String> {
        assert!(self
            .intents
            .last()
            .unwrap()
            .asset_sources
            .iter()
            .any(|source| source == reference));
        self.asset_reads += 1;
        let bytes = self.asset.clone().ok_or("Asset no longer available")?;
        assert!(bytes.len() <= maximum);
        Ok(bytes)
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

fn server() -> DocxToolServer<Host> {
    DocxToolServer::new(
        Host {
            asset: Some(png()),
            ..Default::default()
        },
        Default::default(),
    )
}

fn create_charts(server: &mut DocxToolServer<Host>, count: usize) -> Value {
    let paragraphs: Vec<_> = (0..count)
        .map(|index| json!({"text":format!("Chart heading {index}")}))
        .collect();
    let assets: Vec<_> = (0..count)
        .map(|index| {
            json!({"placement":{"kind":"body","after_paragraph":index},
                "source_ref":"chart.png","format":"png","width_twips":9360,
                "height_twips":4320,"alt_text":format!("Chart {index}")})
        })
        .collect();
    server
        .call(
            "open_docx",
            json!({"create":{"paragraphs":paragraphs},"create_assets":assets}),
        )
        .unwrap()
}

fn inspection(document: &Value, kind: &str) -> Value {
    json!({"docx_id":document["docx_id"],"revision":document["revision"],
        "query":{"kind":kind}})
}

#[test]
fn placement_pages_are_complete_and_cursors_bind_query_handle_and_revision() {
    let mut server = server();
    let opened = create_charts(&mut server, 3);
    let mut first_request = inspection(&opened, "image_placements");
    first_request["limit"] = json!(1);
    let first = server.call("inspect_docx", first_request.clone()).unwrap();
    assert_eq!(first["total"], 3);
    assert_eq!(first["complete"], false);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["placement_index"], 0);
    assert!(!first["warnings"].as_array().unwrap().is_empty());
    assert_eq!(server.call("inspect_docx", first_request).unwrap(), first);

    let mut next_request = inspection(&opened, "image_placements");
    next_request["cursor"] = first["next_cursor"].clone();
    next_request["limit"] = json!(2);
    let next = server.call("inspect_docx", next_request.clone()).unwrap();
    assert_eq!(next["total"], 3);
    assert_eq!(next["complete"], true);
    assert_eq!(next["next_cursor"], Value::Null);
    assert_eq!(next["items"].as_array().unwrap().len(), 2);
    assert_eq!(next["items"][0]["placement_index"], 1);
    assert_eq!(next["items"][1]["placement_index"], 2);
    let anchors: Vec<_> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(next["items"].as_array().unwrap())
        .map(|placement| &placement["anchor"])
        .collect();
    assert_ne!(anchors[0], anchors[1]);
    assert_ne!(anchors[1], anchors[2]);
    assert_ne!(anchors[0], anchors[2]);

    let mut wrong_query = next_request.clone();
    wrong_query["query"] = json!({"kind":"images"});
    assert_eq!(
        server.call("inspect_docx", wrong_query).unwrap_err().code,
        GlassDocxErrorCode::InvalidRequest
    );
    let other = create_charts(&mut server, 3);
    let mut wrong_handle = next_request.clone();
    wrong_handle["docx_id"] = other["docx_id"].clone();
    wrong_handle["revision"] = other["revision"].clone();
    assert_eq!(
        server.call("inspect_docx", wrong_handle).unwrap_err().code,
        GlassDocxErrorCode::InvalidRequest
    );

    let paragraphs = server
        .call("inspect_docx", inspection(&opened, "paragraphs"))
        .unwrap();
    let updated = server
        .call(
            "apply_docx_edits",
            json!({"docx_id":opened["docx_id"],"transaction":{
                "base_revision":opened["revision"],"edits":[{
                    "op":"set_paragraph_text","anchor":paragraphs["items"][0]["anchor"],
                    "text":"Updated chart heading"}]}}),
        )
        .unwrap();
    assert_eq!(
        server
            .call("inspect_docx", next_request.clone())
            .unwrap_err()
            .code,
        GlassDocxErrorCode::StaleRevision
    );
    next_request["revision"] = updated["revision"].clone();
    assert_eq!(
        server.call("inspect_docx", next_request).unwrap_err().code,
        GlassDocxErrorCode::InvalidRequest
    );
    let current = server
        .call("inspect_docx", inspection(&updated, "image_placements"))
        .unwrap();
    assert_eq!(current["total"], 3);
    assert_eq!(current["complete"], true);
}

#[test]
fn inspected_twips_feed_same_size_replacement_and_verified_save_without_raw_xml() {
    let mut server = server();
    let opened = create_charts(&mut server, 1);
    let placements = server
        .call("inspect_docx", inspection(&opened, "image_placements"))
        .unwrap();
    let old = &placements["items"][0];
    assert_eq!(old["geometry"]["width_emu"], "5943600");
    assert_eq!(old["geometry"]["status"], "valid");
    assert_eq!(old["geometry"]["edit_size_twips"]["width_twips"], 9360);
    assert_eq!(old["geometry"]["edit_size_twips"]["height_twips"], 4320);
    assert_eq!(old["geometry"]["fits_insert_image_size_limits"], true);
    assert_eq!(old["kind"], "inline");
    assert_eq!(old["in_table"], false);
    assert_eq!(old["parent_paragraph_id"], Value::Null);
    let paragraphs = server
        .call("inspect_docx", inspection(&opened, "paragraphs"))
        .unwrap();
    let image_paragraph = paragraphs["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|paragraph| paragraph["anchor"] == old["anchor"])
        .unwrap();
    assert_eq!(image_paragraph["text"], "");

    // The caller copies named edit units directly; no XML read or EMU arithmetic.
    assert_eq!(old["paragraph_image_only"], true);
    let updated = server
        .call(
            "apply_docx_edits",
            json!({"docx_id":opened["docx_id"],"transaction":{
                "base_revision":opened["revision"],"edits":[
                    {"op":"replace_image_from_asset","source_ref":"chart.png","format":"png",
                        "anchor":old["anchor"],
                        "width_twips":old["geometry"]["edit_size_twips"]["width_twips"],
                        "height_twips":old["geometry"]["edit_size_twips"]["height_twips"],
                        "alt_text":"Updated chart"}]}}),
        )
        .unwrap();
    let replacement = server
        .call("inspect_docx", inspection(&updated, "image_placements"))
        .unwrap();
    assert_eq!(replacement["total"], 1);
    assert_eq!(replacement["items"][0]["alt_text"], "Updated chart");
    assert_eq!(replacement["items"][0]["geometry"], old["geometry"]);

    server.host_mut().asset = None;
    let verified = server
        .call(
            "verify_docx_edits",
            json!({"docx_id":updated["docx_id"],"revision":updated["revision"]}),
        )
        .unwrap();
    assert_eq!(verified["semantic_verified"], true);
    let saved = server
        .call(
            "save_docx",
            json!({"docx_id":updated["docx_id"],"revision":updated["revision"],
                "destination":"updated.docx"}),
        )
        .unwrap();
    assert_eq!(saved["completion_state"], "saved");
    let document = DocxDocument::open(server.host().output.clone()).unwrap();
    let reopened = document.image_placements().unwrap();
    assert_eq!(reopened.placements.len(), 1);
    let image = &reopened.placements[0];
    assert_eq!(image.alt_text.as_deref(), Some("Updated chart"));
    assert_eq!(image.geometry.width_emu.as_deref(), Some("5943600"));
    assert_eq!(
        image.geometry.edit_size_twips,
        Some(DocxImageSizeTwips {
            width_twips: 9360,
            height_twips: 4320,
        })
    );
    assert_eq!(server.host().asset_reads, 2);
}

fn create_with_logo(server: &mut DocxToolServer<Host>) -> Value {
    server
        .call(
            "open_docx",
            json!({"create":{"paragraphs":[{"text":"Quarterly letter"}],
                "first_page_header":{"text":"Fund name"}},
                "create_assets":[{"placement":{"kind":"first_page_header"},
                    "source_ref":"logo.png","format":"png","width_twips":1440,
                    "height_twips":720,"alt_text":"Old logo"}]}),
        )
        .unwrap()
}

fn apply(server: &mut DocxToolServer<Host>, document: &Value, edits: Value) -> Value {
    server
        .call(
            "apply_docx_edits",
            json!({"docx_id":document["docx_id"],"transaction":{
                "base_revision":document["revision"],"edits":edits}}),
        )
        .unwrap()
}

#[test]
fn a_header_logo_is_resized_described_and_replaced_by_placement_index() {
    let mut server = server();
    let opened = create_with_logo(&mut server);
    let logo = server
        .call("inspect_docx", inspection(&opened, "image_placements"))
        .unwrap()["items"][0]
        .clone();
    assert_eq!(logo["part_kind"], "header");
    assert_eq!(
        logo["position"],
        Value::Null,
        "an inline logo has no position"
    );
    // No bytes travel: the native operation names the placement and its paragraph.
    let resized = apply(
        &mut server,
        &opened,
        json!([{"op":"set_image_properties","anchor":logo["anchor"],
            "placement_index":logo["placement_index"],
            "size_twips":{"width_twips":2160,"height_twips":1080},"alt_text":"Fund logo"}]),
    );
    assert_eq!(resized["receipt"]["verification"]["passed"], true);
    assert_eq!(resized["edit_assets"], json!([]));
    let described = server
        .call("inspect_docx", inspection(&resized, "image_placements"))
        .unwrap()["items"][0]
        .clone();
    assert_eq!(described["alt_text"], "Fund logo");
    assert_eq!(
        described["geometry"]["edit_size_twips"],
        json!({"width_twips":2160,"height_twips":1080})
    );
    assert_eq!(described["media"], logo["media"]);

    // The legacy replacement refuses a header picture; the indexed one swaps it.
    let mut replace = json!({"op":"replace_image_from_asset","anchor":described["anchor"],
        "source_ref":"logo.png","format":"png","width_twips":2880,"height_twips":1440,
        "alt_text":"New logo"});
    let refused = server
        .call(
            "apply_docx_edits",
            json!({"docx_id":resized["docx_id"],"transaction":{
                "base_revision":resized["revision"],"edits":[replace.clone()]}}),
        )
        .unwrap_err();
    assert!(
        refused.message.contains("main-body paragraphs"),
        "{refused:?}"
    );
    replace["placement_index"] = described["placement_index"].clone();
    let replaced = apply(&mut server, &resized, json!([replace]));
    assert_eq!(replaced["edit_assets"][0]["edit_index"], 0);
    let swapped = server
        .call("inspect_docx", inspection(&replaced, "image_placements"))
        .unwrap()["items"][0]
        .clone();
    assert_eq!(swapped["part_kind"], "header");
    assert_eq!(swapped["alt_text"], "New logo");
    assert_eq!(swapped["media"]["part"], "word/media/image1.png");
    server
        .call(
            "save_docx",
            json!({"docx_id":replaced["docx_id"],"revision":replaced["revision"],
                "destination":"logo.docx"}),
        )
        .unwrap();
    let saved = DocxDocument::open(server.host().output.clone()).unwrap();
    let placement = &saved.image_placements().unwrap().placements[0];
    assert_eq!(placement.anchor.part, "word/header1.xml");
    assert_eq!(
        placement.geometry.edit_size_twips,
        Some(DocxImageSizeTwips {
            width_twips: 2880,
            height_twips: 1440,
        })
    );
}

#[test]
fn a_sizeless_replacement_by_index_keeps_the_old_pictures_width() {
    // The agent never sees the asset's pixels, so it cannot fit the frame
    // itself: omitted sizes take the old width at the new image's shape
    // (the asset is square), not the image's pixel size.
    let mut server = server();
    let opened = create_with_logo(&mut server);
    let logo = server
        .call("inspect_docx", inspection(&opened, "image_placements"))
        .unwrap()["items"][0]
        .clone();
    assert_eq!(
        logo["geometry"]["edit_size_twips"],
        json!({"width_twips":1440,"height_twips":720})
    );
    let replace = json!({"op":"replace_image_from_asset","anchor":logo["anchor"],
        "placement_index":logo["placement_index"],"source_ref":"logo.png","format":"png",
        "alt_text":"New logo"});
    let replaced = apply(&mut server, &opened, json!([replace]));
    assert_eq!(replaced["receipt"]["verification"]["passed"], true);
    let swapped = server
        .call("inspect_docx", inspection(&replaced, "image_placements"))
        .unwrap()["items"][0]
        .clone();
    assert_eq!(
        swapped["geometry"]["edit_size_twips"],
        json!({"width_twips":1440,"height_twips":1440})
    );
}

#[test]
fn a_placement_index_that_names_another_paragraph_is_refused() {
    let mut server = server();
    let opened = create_charts(&mut server, 2);
    let placements = server
        .call("inspect_docx", inspection(&opened, "image_placements"))
        .unwrap();
    let error = server
        .call(
            "apply_docx_edits",
            json!({"docx_id":opened["docx_id"],"transaction":{
                "base_revision":opened["revision"],"edits":[{
                    "op":"set_image_properties","anchor":placements["items"][0]["anchor"],
                    "placement_index":1,"alt_text":"Wrong chart"}]}}),
        )
        .unwrap_err();
    assert_eq!(error.code, GlassDocxErrorCode::EditRefused);
    assert!(
        error.message.contains("not in the anchored paragraph"),
        "{error:?}"
    );
}
