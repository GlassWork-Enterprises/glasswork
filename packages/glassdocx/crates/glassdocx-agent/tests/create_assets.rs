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
    authorized: Vec<DocxToolIntent>,
    reads: Vec<(String, usize)>,
    traces: Vec<DocxToolTrace>,
    output: Vec<u8>,
    deny: bool,
    returned_size: Option<usize>,
}
impl DocxToolHost for Host {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        self.authorized.push(intent.clone());
        if self.deny {
            Err("Image read denied".into())
        } else {
            Ok(())
        }
    }
    fn resolve_source(&mut self, _: &str) -> Result<Vec<u8>, String> {
        Err("No document source".into())
    }
    fn resolve_asset(&mut self, reference: &str, maximum: usize) -> Result<Vec<u8>, String> {
        assert!(self.authorized[0]
            .asset_sources
            .iter()
            .any(|v| v == reference));
        self.reads.push((reference.into(), maximum));
        Ok(self.returned_size.map_or_else(png, |size| vec![0; size]))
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
    fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String> {
        self.traces.push(trace.clone());
        Ok(())
    }
}
fn asset(placement: Value, reference: &str) -> Value {
    json!({"placement":placement,"source_ref":reference,"format":"png","width_twips":1440,"height_twips":720,"alt_text":"Investor chart"})
}
fn request(assets: Vec<Value>) -> Value {
    json!({"create":{"title":"Investor letter","paragraphs":[{"text":"Evidence"}],"first_page_header":{"text":"Example Holdings"}},"create_assets":assets})
}
#[test]
fn authorized_refs_create_retained_images_and_auditable_hashes_without_wire_bytes() {
    let mut server = DocxToolServer::new(Host::default(), Default::default());
    let input = request(vec![
        asset(json!({"kind":"first_page_header"}), "logo.png"),
        asset(json!({"kind":"body","after_paragraph":0}), "chart.png"),
    ]);
    assert_eq!(
        server
            .intent_for("open_docx", &input)
            .unwrap()
            .asset_sources,
        ["logo.png", "chart.png"]
    );
    assert!(server.host().reads.is_empty());
    let opened = server.call("open_docx", input.clone()).unwrap();
    assert_eq!(opened["creation_assets"][0]["byte_count"], png().len());
    assert_eq!(
        opened["creation_assets"][1]["sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    let images = server.call("inspect_docx",json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"images"}})).unwrap();
    assert_eq!(images["items"].as_array().unwrap().len(), 2);
    server.call("save_docx",json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":"letter.docx"})).unwrap();
    let reopened = DocxDocument::open(server.host().output.clone()).unwrap();
    assert_eq!(reopened.descriptor().images.len(), 2);
    assert_eq!(server.host().reads.len(), 2);
    assert_eq!(server.host().traces[0].request, input);
    let schema = serde_json::to_string(&tool_catalog()[0]["inputSchema"]).unwrap();
    assert!(schema.contains("source_ref"));
    assert!(!schema.contains("\"bytes\""));
    assert!(!schema.contains("body_images"));
    // The host-facing text schema must carry every core creation metadata field;
    // only the explicitly hydrated body image collection is intentionally absent.
    let core = serde_json::to_value(DocxCreateSpec::default()).unwrap();
    let content = serde_json::to_value(DocxCreateContent::default()).unwrap();
    let core_fields: Vec<_> = core
        .as_object()
        .unwrap()
        .keys()
        .filter(|key| key.as_str() != "body_images")
        .collect();
    assert_eq!(
        core_fields,
        content.as_object().unwrap().keys().collect::<Vec<_>>()
    );
}
#[test]
fn denied_or_invalid_assets_never_read_and_cannot_smuggle_inline_bytes() {
    let mut server = DocxToolServer::new(
        Host {
            deny: true,
            ..Default::default()
        },
        Default::default(),
    );
    let body = asset(json!({"kind":"body","after_paragraph":0}), "private.png");
    assert!(server
        .call("open_docx", request(vec![body.clone()]))
        .is_err());
    assert!(server.host().reads.is_empty());
    assert_eq!(server.host().traces.len(), 1);
    let mut server = DocxToolServer::new(Host::default(), Default::default());
    for input in [
        request(vec![asset(
            json!({"kind":"body","after_paragraph":1}),
            "bad.png",
        )]),
        request(vec![
            asset(json!({"kind":"first_page_header"}), "a.png"),
            asset(json!({"kind":"first_page_header"}), "b.png"),
        ]),
        json!({"source":"document.docx","create_assets":[body.clone()]}),
        json!({"create":{"body_images":[{"bytes":[1,2,3]}]}}),
        json!({"create":{"first_page_header":{"image":{"bytes":[1]}}}}),
        request(vec![body; MAX_CREATE_IMAGES + 1]),
    ] {
        assert!(server.call("open_docx", input).is_err());
    }
    assert!(server.host().authorized.is_empty());
    assert!(server.host().reads.is_empty());
}
#[test]
fn per_asset_and_combined_byte_limits_hold_even_for_an_uncooperative_host() {
    let body = asset(json!({"kind":"body","after_paragraph":0}), "chart.png");
    let mut server = DocxToolServer::new(
        Host {
            returned_size: Some(MAX_CREATE_IMAGE_BYTES + 1),
            ..Default::default()
        },
        Default::default(),
    );
    assert_eq!(
        server
            .call("open_docx", request(vec![body.clone()]))
            .unwrap_err()
            .code,
        GlassDocxErrorCode::ResourceLimit
    );
    assert_eq!(server.host().reads[0].1, MAX_CREATE_IMAGE_BYTES);
    let mut server = DocxToolServer::new(
        Host {
            returned_size: Some(MAX_CREATE_IMAGE_BYTES),
            ..Default::default()
        },
        Default::default(),
    );
    assert_eq!(
        server
            .call("open_docx", request(vec![body; 5]))
            .unwrap_err()
            .code,
        GlassDocxErrorCode::ResourceLimit
    );
    assert_eq!(server.host().reads.len(), 4);
    assert!(server.host().output.is_empty());
}
