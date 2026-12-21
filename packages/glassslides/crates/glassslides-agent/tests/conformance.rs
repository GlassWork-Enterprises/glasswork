//! The canonical slides tool contract, driven through a stub host the way
//! GlassWork and the CLI's MCP server drive it, and through `McpSession`.
use glassslides_agent::*;
use glassslides_core::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

const REPORT: &[u8] = include_bytes!("../../glassslides-core/fixtures/slides/report.pptx");
const PPTX_MAIN: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
/// A 1x1 red PNG.
const PIXEL_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1,
    1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[derive(Default)]
struct Host {
    sources: BTreeMap<String, Vec<u8>>,
    assets: BTreeMap<String, Vec<u8>>,
    outputs: BTreeMap<String, Vec<u8>>,
    /// Every authorization and every read or write, in call order.
    events: Vec<String>,
    traces: Vec<SlidesToolTrace>,
    asset_reads: usize,
    deny_save: bool,
    deny_assets: bool,
    fail_audit: bool,
    checkpoint: Option<Result<bool, String>>,
    drafts: Vec<Vec<u8>>,
}

impl SlidesToolHost for Host {
    fn authorize(&mut self, intent: &SlidesToolIntent) -> Result<(), String> {
        self.events.push(format!(
            "authorize {}",
            json!(intent.action).as_str().unwrap()
        ));
        if self.deny_save && intent.action == SlidesToolAction::Save {
            return Err("Save capability denied".into());
        }
        if self.deny_assets && !intent.asset_sources.is_empty() {
            return Err("Picture capability denied".into());
        }
        if let (Some(source), Some(expected)) = (&intent.source, &intent.source_revision) {
            if SlidesRevision::of(self.sources.get(source).ok_or("source missing")?) != *expected {
                return Err("Source changed outside the session".into());
            }
        }
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.events.push(format!("read {reference}"));
        self.sources
            .get(reference)
            .cloned()
            .ok_or_else(|| "Unknown source".into())
    }
    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        self.asset_reads += 1;
        self.events.push(format!("read {reference}"));
        let bytes = self.assets.get(reference).ok_or("Unknown asset")?;
        if bytes.len() > max_bytes {
            return Err("Asset exceeds its allowance".into());
        }
        Ok(bytes.clone())
    }
    fn write_output(
        &mut self,
        intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<SlidesOutputRef, String> {
        let extension = intent.format.ok_or("no format")?.extension();
        let reference = intent
            .destination
            .clone()
            .unwrap_or_else(|| format!("output-v2.{extension}"));
        if !reference.ends_with(&format!(".{extension}")) {
            return Err(format!("Output must use the .{extension} extension"));
        }
        if self.outputs.contains_key(&reference) {
            return Err("Output already exists".into());
        }
        self.events.push(format!("write {reference}"));
        self.outputs.insert(reference.clone(), bytes.to_vec());
        Ok(SlidesOutputRef {
            reference,
            revision: SlidesRevision::of(bytes),
        })
    }
    fn retain_draft(
        &mut self,
        _pptx_id: &str,
        _intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<bool, String> {
        let retained = self.checkpoint.clone().unwrap_or(Ok(false))?;
        if retained {
            self.drafts.push(bytes.to_vec());
        }
        Ok(retained)
    }
    fn record_trace(&mut self, trace: &SlidesToolTrace) -> Result<(), String> {
        if self.fail_audit {
            return Err("Audit unavailable".into());
        }
        self.traces.push(trace.clone());
        Ok(())
    }
}

fn host() -> Host {
    let mut host = Host::default();
    host.sources.insert("source".into(), REPORT.to_vec());
    host.assets.insert("pixel.png".into(), PIXEL_PNG.to_vec());
    host
}

fn server() -> SlidesToolServer<Host> {
    SlidesToolServer::new(host(), SlidesToolLimits::default())
}

fn open(server: &mut SlidesToolServer<Host>) -> Value {
    server
        .call("open_pptx", json!({"source": "source"}))
        .unwrap()
}

fn inspect(server: &mut SlidesToolServer<Host>, opened: &Value, query: Value) -> Value {
    server
        .call(
            "inspect_pptx",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"], "query": query}),
        )
        .unwrap()
}

/// The first editable text object on the first slide.
fn title_anchor(server: &mut SlidesToolServer<Host>, opened: &Value) -> Value {
    let shapes = inspect(
        server,
        opened,
        json!({"kind": "shapes", "slide_part": "ppt/slides/slide1.xml"}),
    );
    shapes["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|shape| shape["editable_text"] == true)
        .unwrap()["anchor"]
        .clone()
}

fn set_text(opened: &Value, revision: &Value, anchor: &Value, text: &str) -> Value {
    json!({
        "pptx_id": opened["pptx_id"],
        "transaction": {
            "base_revision": revision,
            "edits": [{"op": "set_text", "anchor": anchor, "text": text}],
        },
    })
}

/// report.pptx with its presentation content type replaced.
fn repackaged(content_type: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(REPORT)).unwrap();
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        if name == "[Content_Types].xml" {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.contains(PPTX_MAIN));
            bytes = text.replace(PPTX_MAIN, content_type).into_bytes();
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn canonical_workflow_preserves_the_source_and_replays_every_versioned_trace() {
    let mut server = server();
    let opened = open(&mut server);
    assert_eq!(opened["contract_version"], CONTRACT_VERSION);
    assert_eq!(opened["deck"]["format"], "pptx");
    assert_eq!(opened["deck"]["slide_count"], 2);
    let page = server
        .call(
            "inspect_pptx",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"],
                   "query": {"kind": "slides"}, "limit": 1}),
        )
        .unwrap();
    assert_eq!(page["complete"], false);
    assert!(page["next_cursor"].as_str().unwrap().starts_with("v1:1:"));
    let anchor = title_anchor(&mut server, &opened);
    let applied = server
        .call(
            "apply_pptx_edits",
            set_text(&opened, &opened["revision"], &anchor, "Edited title"),
        )
        .unwrap();
    assert_eq!(applied["completion_state"], "edited_not_saved");
    assert_eq!(applied["receipt"]["verification"]["passed"], true);
    let edited = &json!({"pptx_id": opened["pptx_id"], "revision": applied["revision"]});
    let pictured = server
        .call(
            "apply_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "transaction": {
                "base_revision": applied["revision"],
                "edits": [{"op": "insert_image_from_asset", "part": "ppt/slides/slide2.xml",
                           "rect": {"x": 10.0, "y": 10.0, "width": 40.0, "height": 40.0, "rotation": 0.0},
                           "source_ref": "pixel.png", "alt_text": "A red pixel"}],
            }}),
        )
        .unwrap();
    assert_eq!(pictured["edit_assets"][0]["byte_count"], PIXEL_PNG.len());
    assert_eq!(
        pictured["receipt"]["created_shapes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // The stale revision of the first edit no longer reaches the handle.
    assert_eq!(
        server
            .call("verify_pptx_edits", edited.clone())
            .unwrap_err()
            .code,
        EditSessionErrorCode::StaleRevision
    );
    let current = json!({"pptx_id": opened["pptx_id"], "revision": pictured["revision"]});
    let rendered = inspect(
        &mut server,
        &current,
        json!({"kind": "render", "slide_part": "ppt/slides/slide1.xml", "png_width": 320}),
    );
    assert!(
        rendered["items"][0]["png"]["base64"]
            .as_str()
            .unwrap()
            .len()
            > 100
    );
    let verified = server.call("verify_pptx_edits", current.clone()).unwrap();
    assert_eq!(verified["semantic_verified"], true);
    assert_eq!(verified["rendered_verified"], false);
    assert_eq!(verified["receipt"]["output_revision"], pictured["revision"]);
    let saved = server.call("save_pptx", current).unwrap();
    assert_eq!(saved["completion_state"], "saved");
    assert_eq!(saved["format"], "pptx");
    assert_eq!(server.host().sources["source"], REPORT);
    let output = SlidesDocument::open(server.host().outputs["output-v2.pptx"].clone()).unwrap();
    assert_eq!(
        output.revision(),
        &serde_json::from_value(pictured["revision"].clone()).unwrap()
    );
    assert!(output.descriptor().slides[0]
        .shapes
        .iter()
        .any(|shape| shape.text() == "Edited title"));

    // A fresh server under the same namespace, fed only the recorded
    // requests and the same host inputs, reproduces every result and output.
    let mut replay = SlidesToolServer::with_session_id(
        host(),
        SlidesToolLimits::default(),
        server.session_id().to_string(),
    );
    assert!(server.host().traces.len() >= 9);
    for trace in &server.host().traces {
        assert_eq!(trace.contract_version, CONTRACT_VERSION);
        let result = match replay.call(&trace.tool, trace.request.clone()) {
            Ok(value) => value,
            Err(failure) => json!({"error": failure}),
        };
        assert_eq!(result, trace.result, "{} diverged on replay", trace.tool);
    }
    assert_eq!(server.host().outputs, replay.host().outputs);
}

#[test]
fn stale_revisions_changed_sources_and_denied_publication_never_write() {
    let mut server = server();
    let opened = open(&mut server);
    let anchor = title_anchor(&mut server, &opened);
    let applied = server
        .call(
            "apply_pptx_edits",
            set_text(&opened, &opened["revision"], &anchor, "Edited"),
        )
        .unwrap();
    // The pre-edit revision is stale everywhere, including a second apply.
    let stale = server
        .call(
            "inspect_pptx",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"], "query": {"kind": "deck"}}),
        )
        .unwrap_err();
    assert_eq!(stale.code, EditSessionErrorCode::StaleRevision);
    assert!(stale
        .message
        .contains("latest successful apply_pptx_edits result"));
    server
        .call(
            "inspect_pptx",
            json!({"pptx_id":opened["pptx_id"], "revision":applied["revision"], "query":{"kind":"deck"}}),
        )
        .unwrap();

    let again = server
        .call(
            "apply_pptx_edits",
            set_text(&opened, &opened["revision"], &anchor, "Again"),
        )
        .unwrap_err();
    assert_eq!(again.code, EditSessionErrorCode::StaleRevision);
    let save = json!({"pptx_id": opened["pptx_id"], "revision": applied["revision"]});
    // A cached replay proves the edit, not authorization or source freshness.
    server.call("verify_pptx_edits", save.clone()).unwrap();
    server.host_mut().deny_save = true;
    assert_eq!(
        server.call("save_pptx", save.clone()).unwrap_err().code,
        EditSessionErrorCode::EditRefused
    );
    assert!(server.host().outputs.is_empty());
    server.host_mut().deny_save = false;
    server.host_mut().sources.insert("source".into(), vec![1]);
    assert!(server.call("save_pptx", save).is_err());
    assert!(server.host().outputs.is_empty());
}

#[test]
fn save_names_the_declared_format_and_refuses_a_package_without_one() {
    let mut host = host();
    host.sources.insert(
        "macro".into(),
        repackaged("application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml"),
    );
    host.sources.insert(
        "show".into(),
        repackaged(
            "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
        ),
    );
    let mut server = SlidesToolServer::new(host, SlidesToolLimits::default());
    let opened = server
        .call("open_pptx", json!({"source": "macro"}))
        .unwrap();
    assert_eq!(opened["deck"]["format"], "pptm");
    let save = json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"]});
    assert_eq!(
        server.intent_for("save_pptx", &save).unwrap().format,
        Some(SlidesFormat::Pptm)
    );
    let mut misnamed = save.clone();
    misnamed["destination"] = json!("deck.pptx");
    assert!(server.call("save_pptx", misnamed).is_err());
    let saved = server.call("save_pptx", save).unwrap();
    assert_eq!(saved["output"]["reference"], "output-v2.pptm");
    assert_eq!(saved["format"], "pptm");

    let opened = server.call("open_pptx", json!({"source": "show"})).unwrap();
    assert_eq!(opened["deck"]["format"], Value::Null);
    let refused = server
        .call(
            "save_pptx",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"]}),
        )
        .unwrap_err();
    assert_eq!(refused.code, EditSessionErrorCode::EditRefused);
    assert!(refused.message.contains("content type"));
    assert_eq!(server.host().outputs.len(), 1);
    // A created deck is a pptx and has no source to guard.
    let created = server
        .call(
            "open_pptx",
            json!({"create": {"slides": [{"title": "Plan", "bullets": ["One"], "notes": ["Say it"]}]}}),
        )
        .unwrap();
    assert_eq!(created["deck"]["format"], "pptx");
    let intent = server
        .intent_for(
            "save_pptx",
            &json!({"pptx_id": created["pptx_id"], "revision": created["revision"]}),
        )
        .unwrap();
    assert_eq!(intent.source, None);
    assert_eq!(intent.format, Some(SlidesFormat::Pptx));
}

/// The core operation tags, read from the core's own schema, whose test
/// already requires a sample of every `SlidesOperation` variant.
fn core_operation_tags() -> BTreeSet<String> {
    let schema = serde_json::to_value(schemars::schema_for!(SlidesTransaction)).unwrap();
    schema["definitions"]["SlidesOperation"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|branch| {
            branch["properties"]["op"]["enum"][0]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[test]
fn every_core_operation_is_reachable_through_apply_pptx_edits() {
    let catalog = tool_catalog();
    let schema = &catalog[2]["inputSchema"];
    let wire: BTreeSet<String> = schema["definitions"]["SlidesOperation"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|branch| {
            branch["properties"]["op"]["enum"][0]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let core = core_operation_tags();
    assert!(core.len() >= 23, "the core lists {} operations", core.len());
    assert_eq!(wire, core);
    // The tool union references the core union and the asset operation.
    let union = schema["definitions"]["SlidesToolOperation"]["anyOf"].to_string();
    assert!(union.contains("#/definitions/SlidesOperation"));
    assert!(union.contains("#/definitions/SlidesAssetOperation"));
    assert!(schema.to_string().contains("insert_image_from_asset"));
    // Each core operation also parses through the request type.
    for tag in &core {
        let request = json!({"pptx_id": "x", "transaction": {
            "base_revision": {"byte_size": 1, "content_hash": "0".repeat(64)},
            "edits": [{"op": tag}],
        }});
        let message = serde_json::from_value::<ApplyPptxEditsRequest>(request)
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("missing field"),
            "{tag} is not a core operation the request parses: {message}"
        );
    }
}

#[test]
fn schema_catalog_is_exact_and_unknown_fields_refuse() {
    let tools = tool_catalog();
    assert_eq!(tools.as_array().unwrap().len(), TOOL_NAMES.len());
    for (index, name) in TOOL_NAMES.iter().enumerate() {
        assert_eq!(tools[index]["name"], *name);
        assert_eq!(
            tools[index]["inputSchema"]["additionalProperties"], false,
            "{name} accepts unknown fields"
        );
    }
    let kinds: BTreeSet<String> = tools[1]["inputSchema"]["definitions"]["PptxQuery"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|branch| {
            branch["properties"]["kind"]["enum"][0]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let expected: BTreeSet<String> = [
        "deck",
        "slides",
        "shapes",
        "table",
        "find",
        "layouts",
        "notes",
        "unmappable",
        "render",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(kinds, expected);
    let limit = &tools[1]["inputSchema"]["properties"]["limit"];
    assert_eq!(limit["minimum"].as_f64(), Some(1.0));
    assert_eq!(limit["maximum"].as_f64(), Some(MAX_INSPECT_LIMIT as f64));
    let mut server = server();
    assert!(server
        .call("open_pptx", json!({"source": "source", "surprise": true}))
        .is_err());
    assert_eq!(server.host().traces.len(), 1, "a refusal is still audited");
    let opened = open(&mut server);
    for query in [
        json!({"kind": "deck", "surprise": true}),
        json!({"kind": "shapes", "slide_part": "ppt/slides/slide1.xml", "surprise": true}),
        json!({"kind": "cells"}),
        json!({"kind": "table", "anchor": {"part": "ppt/slides/slide2.xml", "shape_id": "1"}, "surprise": true}),
    ] {
        assert_eq!(
            server
                .call(
                    "inspect_pptx",
                    json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"], "query": query}),
                )
                .unwrap_err()
                .code,
            EditSessionErrorCode::InvalidRequest,
            "{query} was accepted"
        );
    }
    for edit in [
        json!({"op": "delete_slide", "part": "ppt/slides/slide2.xml", "surprise": true}),
        json!({"op": "insert_image_from_asset", "part": "ppt/slides/slide2.xml",
               "source_ref": "pixel.png", "alt_text": "x", "bytes": [1]}),
        json!({"op": "patch_part", "part": "ppt/slides/slide1.xml", "xml": "<p:sld/>"}),
    ] {
        let request = json!({"pptx_id": opened["pptx_id"], "transaction": {
            "base_revision": opened["revision"], "edits": [edit]}});
        assert_eq!(
            server.call("apply_pptx_edits", request).unwrap_err().code,
            EditSessionErrorCode::InvalidRequest
        );
    }
    assert_eq!(server.host().asset_reads, 0);
}

#[test]
fn the_catalog_states_limits_from_the_constants_that_enforce_them() {
    let tools = tool_catalog();
    let description = |index: usize| tools[index]["description"].as_str().unwrap().to_owned();
    let limits = RESOURCE_LIMITS;
    assert!(description(0).contains(&format!("1 to {} slides", limits.max_created_slides)));
    assert!(description(0).contains(&format!("{MAX_REFERENCE_BYTES} JSON-encoded bytes")));
    assert!(description(1).contains(&format!("at most {MAX_INSPECT_LIMIT} a page")));
    assert!(description(1).contains(&format!("at most {} hits", limits.max_search_hits)));
    assert!(description(1).contains(&format!(
        "from {} to {} pixels wide",
        limits.min_render_width, limits.max_render_width
    )));
    for stated in [
        format!("1 to {} edits", limits.max_transaction_operations),
        format!("at most {} bytes", limits.max_image_preview_bytes),
        format!("{} pixels a side", limits.max_image_preview_edge_pixels),
        format!("{} pixels in all", limits.max_image_preview_pixels),
        format!("{MAX_TRANSACTION_ASSET_BYTES} bytes of pictures a transaction"),
        format!(
            "previews at most {} bytes of pictures",
            limits.image_preview_budget_bytes
        ),
    ] {
        assert!(
            description(2).contains(&stated),
            "apply does not state {stated}"
        );
    }
    let edits =
        &tools[2]["inputSchema"]["definitions"]["SlidesToolTransaction"]["properties"]["edits"];
    assert_eq!(edits["maxItems"], limits.max_transaction_operations);
    assert_eq!(
        SlidesToolLimits::default().max_operations,
        limits.max_transaction_operations
    );
}

#[test]
fn cursors_bind_handle_revision_and_query_and_numeric_offsets_refuse() {
    let mut server = server();
    let opened = open(&mut server);
    let mut query = json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"],
                           "query": {"kind": "slides"}, "limit": 1});
    let first = server.call("inspect_pptx", query.clone()).unwrap();
    assert_eq!(first["total"], 2);
    query["cursor"] = first["next_cursor"].clone();
    let second = server.call("inspect_pptx", query.clone()).unwrap();
    assert_eq!(second["items"][0]["slide_index"], 1);
    assert_eq!(second["complete"], true);
    assert_eq!(second["next_cursor"], Value::Null);
    // The cursor does not bind the page size.
    let mut wider = query.clone();
    wider["limit"] = json!(5);
    assert!(server.call("inspect_pptx", wider).is_ok());
    // A page size out of range refuses rather than being clamped.
    for limit in [0, MAX_INSPECT_LIMIT + 1] {
        let mut sized = query.clone();
        sized["limit"] = json!(limit);
        let failure = server.call("inspect_pptx", sized).unwrap_err();
        assert_eq!(failure.code, EditSessionErrorCode::InvalidRequest);
        assert!(failure.message.contains("limit"), "{}", failure.message);
    }
    let mut changed = query.clone();
    changed["query"] = json!({"kind": "notes"});
    assert!(server
        .call("inspect_pptx", changed)
        .unwrap_err()
        .message
        .contains("cursor"));
    let other = open(&mut server);
    let mut changed = query.clone();
    changed["pptx_id"] = other["pptx_id"].clone();
    assert!(server.call("inspect_pptx", changed).is_err());
    for forged in [json!(1), json!("1"), json!("v1:1:00")] {
        let mut changed = query.clone();
        changed["cursor"] = forged.clone();
        assert_eq!(
            server.call("inspect_pptx", changed).unwrap_err().code,
            EditSessionErrorCode::InvalidRequest,
            "{forged} was accepted"
        );
    }
    let anchor = title_anchor(&mut server, &opened);
    let applied = server
        .call(
            "apply_pptx_edits",
            set_text(&opened, &opened["revision"], &anchor, "Updated"),
        )
        .unwrap();
    query["revision"] = applied["revision"].clone();
    assert!(server
        .call("inspect_pptx", query)
        .unwrap_err()
        .message
        .contains("cursor"));
}

#[test]
fn every_query_kind_reads_the_current_revision() {
    let mut server = server();
    let opened = open(&mut server);
    let deck = inspect(&mut server, &opened, json!({"kind": "deck"}));
    assert_eq!(deck["items"][0], opened["deck"]);
    assert_eq!(
        deck["items"][0]["capabilities"]["native_powerpoint_rendering"],
        false
    );
    let layouts = inspect(&mut server, &opened, json!({"kind": "layouts"}));
    assert_eq!(layouts["total"], opened["deck"]["layout_count"]);
    assert!(layouts["items"][0]["part"]
        .as_str()
        .unwrap()
        .starts_with("ppt/slideLayouts/"));
    let notes = inspect(&mut server, &opened, json!({"kind": "notes"}));
    assert_eq!(notes["total"], 2);
    let one = inspect(
        &mut server,
        &opened,
        json!({"kind": "notes", "slide_part": "ppt/slides/slide2.xml"}),
    );
    assert_eq!(one["items"][0], notes["items"][1]);
    let shapes = inspect(
        &mut server,
        &opened,
        json!({"kind": "shapes", "slide_part": "ppt/slides/slide1.xml"}),
    );
    let shape = &shapes["items"][0];
    assert!(shape["anchor"]["shape_id"].is_string());
    assert!(shape["member_count"].is_u64());
    assert!(shape.get("members").is_none());
    assert!(shape.get("paragraphs").is_none());
    let text = shapes["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|shape| shape["text"].as_str().unwrap())
        .collect::<String>();
    let needle: String = text.split_whitespace().next().unwrap().to_owned();
    let found = inspect(
        &mut server,
        &opened,
        json!({"kind": "find", "text": needle}),
    );
    assert!(found["total"].as_u64().unwrap() >= 1);
    assert_eq!(found["complete"], true);
    let unmappable = inspect(&mut server, &opened, json!({"kind": "unmappable"}));
    let opaque = SlidesDocument::open(REPORT.to_vec())
        .unwrap()
        .descriptor()
        .slides
        .iter()
        .flat_map(|slide| &slide.shapes)
        .filter(|shape| shape.opaque_kind.is_some())
        .count();
    assert_eq!(unmappable["total"], opaque);
    let rendered = inspect(&mut server, &opened, json!({"kind": "render"}));
    assert_eq!(rendered["total"], 2);
    let fits = rendered["items"][0]["text_fit"].as_array().unwrap();
    assert!(!fits.is_empty());
    assert!(fits[0]["measuring_faces"].is_array());
    assert!(rendered["items"][0].get("png").is_none());
    assert!(rendered["warnings"][0]
        .as_str()
        .unwrap()
        .contains("not PowerPoint"));
    let mut paged = json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"],
                           "query": {"kind": "render"}, "limit": 1});
    let first = server.call("inspect_pptx", paged.clone()).unwrap();
    paged["cursor"] = first["next_cursor"].clone();
    let second = server.call("inspect_pptx", paged).unwrap();
    assert_eq!(first["items"][0], rendered["items"][0]);
    assert_eq!(second["items"][0], rendered["items"][1]);
    for (query, refusal) in [
        (json!({"kind": "find", "text": "  "}), "blank"),
        (
            json!({"kind": "shapes", "slide_part": "ppt/slides/slide9.xml"}),
            "slide_part",
        ),
        (json!({"kind": "render", "png_width": 100}), "png_width"),
        (json!({"kind": "render", "png_width": 4000}), "png_width"),
        (
            json!({"kind": "table", "anchor": shape["anchor"]}),
            "no readable table",
        ),
    ] {
        let failure = server
            .call(
                "inspect_pptx",
                json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"], "query": query}),
            )
            .unwrap_err();
        assert_eq!(failure.code, EditSessionErrorCode::InvalidRequest);
        assert!(failure.message.contains(refusal), "{}", failure.message);
    }
}

/// A record too large for a page is left out in place, naming the fix, and
/// paging moves on to the next one.
#[test]
fn a_record_over_the_page_budget_is_left_out_and_paging_moves_past_it() {
    let mut server = SlidesToolServer::new(
        host(),
        SlidesToolLimits {
            max_result_bytes: 16 * 1024,
            ..Default::default()
        },
    );
    let opened = open(&mut server);
    let mut request = json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"],
                             "query": {"kind": "render", "png_width": 1920}, "limit": 1});
    let mut slides = Vec::new();
    loop {
        let page = server.call("inspect_pptx", request.clone()).unwrap();
        let record = page["items"][0].clone();
        assert_eq!(record["omitted"], true);
        assert!(record["bytes"].as_u64().unwrap() > 16 * 1024);
        assert!(record["reason"]
            .as_str()
            .unwrap()
            .contains("smaller png_width"));
        assert!(record.get("png").is_none());
        slides.push(record["part"].clone());
        if page["next_cursor"].is_null() {
            assert_eq!(page["complete"], true);
            break;
        }
        request["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(
        slides,
        [
            json!("ppt/slides/slide1.xml"),
            json!("ppt/slides/slide2.xml")
        ]
    );
}

/// A banker-sized table reads as its size in `shapes` and cell by cell in
/// `table`, so the objects after it stay reachable and every cell can be
/// found and edited by the indices `set_table_cell_text` takes.
#[test]
fn a_large_table_never_hides_later_objects_and_reads_cell_by_cell() {
    for (rows, columns) in [(10, 6), (21, 10)] {
        let mut server = server();
        let opened = open(&mut server);
        let grid: Vec<Vec<String>> = (0..rows)
            .map(|row| {
                (0..columns)
                    .map(|column| format!("r{row}c{column}"))
                    .collect()
            })
            .collect();
        let inserted = server
            .call(
                "apply_pptx_edits",
                json!({"pptx_id": opened["pptx_id"], "transaction": {
                    "base_revision": opened["revision"],
                    "edits": [
                        {"op": "insert_table", "part": "ppt/slides/slide2.xml",
                         "rect": {"x": 10.0, "y": 10.0, "width": 600.0, "height": 380.0, "rotation": 0.0},
                         "rows": grid, "header": true},
                        {"op": "insert_text_box", "part": "ppt/slides/slide2.xml",
                         "rect": {"x": 620.0, "y": 10.0, "width": 90.0, "height": 40.0, "rotation": 0.0},
                         "text": "After the table"},
                    ]}}),
            )
            .unwrap();
        let table_anchor = inserted["receipt"]["created_shapes"][0].clone();
        let mut request = json!({"pptx_id": opened["pptx_id"], "revision": inserted["revision"],
                                 "query": {"kind": "shapes", "slide_part": "ppt/slides/slide2.xml"}});
        let mut shapes = Vec::new();
        loop {
            let page = server.call("inspect_pptx", request.clone()).unwrap();
            shapes.extend(page["items"].as_array().unwrap().iter().cloned());
            if page["next_cursor"].is_null() {
                assert_eq!(page["complete"], true);
                break;
            }
            request["cursor"] = page["next_cursor"].clone();
        }
        let table = shapes
            .iter()
            .position(|shape| shape["anchor"] == table_anchor)
            .unwrap();
        assert_eq!(
            shapes[table]["table"],
            json!({"row_count": rows, "column_count": columns, "has_merged_cells": false})
        );
        assert!(shapes
            .iter()
            .all(|shape| shape.get("omitted").is_none() && shape.get("paragraphs").is_none()));
        assert_eq!(shapes.last().unwrap()["text"], "After the table");
        assert!(shapes.len() - 1 > table);

        let mut request = json!({"pptx_id": opened["pptx_id"], "revision": inserted["revision"],
                                 "query": {"kind": "table", "anchor": table_anchor}, "limit": 100});
        let mut cells = Vec::new();
        loop {
            let page = server.call("inspect_pptx", request.clone()).unwrap();
            assert_eq!(page["total"], rows * columns);
            cells.extend(page["items"].as_array().unwrap().iter().cloned());
            if page["next_cursor"].is_null() {
                assert_eq!(page["complete"], true);
                break;
            }
            request["cursor"] = page["next_cursor"].clone();
        }
        assert_eq!(cells.len(), rows * columns);
        for cell in &cells {
            let (row, column) = (
                cell["row"].as_u64().unwrap(),
                cell["column"].as_u64().unwrap(),
            );
            assert_eq!(cell["text"], format!("r{row}c{column}"));
            assert_eq!(cell["editable_text"], true);
        }
        let last = cells.last().unwrap();
        let edited = server
            .call(
                "apply_pptx_edits",
                json!({"pptx_id": opened["pptx_id"], "transaction": {
                    "base_revision": inserted["revision"],
                    "edits": [{"op": "set_table_cell_text", "anchor": table_anchor,
                               "row": last["row"], "column": last["column"], "text": "Edited"}]}}),
            )
            .unwrap();
        assert_eq!(edited["receipt"]["verification"]["passed"], true);
    }
}

#[test]
fn metadata_and_result_budgets_leave_the_handle_unchanged() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let session = SlidesSession::new(
        document.clone(),
        SlidesSessionLimits {
            max_history_revisions: 1,
            max_history_bytes: usize::MAX,
            max_events: 256,
        },
    )
    .unwrap();
    // The retained cost of an open handle is exactly what the session
    // accounts: the live revision's bytes, descriptor and previews.
    let open_size = session.retained_bytes();
    let mut bounded = SlidesToolServer::new(
        host(),
        SlidesToolLimits {
            max_retained_bytes: open_size - 1,
            ..Default::default()
        },
    );
    assert_eq!(
        bounded
            .call("open_pptx", json!({"source": "source"}))
            .unwrap_err()
            .code,
        EditSessionErrorCode::ResourceLimit
    );
    let mut bounded = SlidesToolServer::new(
        host(),
        SlidesToolLimits {
            max_retained_bytes: open_size,
            ..Default::default()
        },
    );
    bounded.host_mut().checkpoint = Some(Ok(true));
    let opened = open(&mut bounded);
    let anchor = title_anchor(&mut bounded, &opened);
    let edit = set_text(&opened, &opened["revision"], &anchor, "Changed");
    assert_eq!(
        bounded.call("apply_pptx_edits", edit).unwrap_err().code,
        EditSessionErrorCode::ResourceLimit
    );
    // The handle kept its revision and has no edit to replay.
    let verified = bounded
        .call(
            "verify_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"]}),
        )
        .unwrap();
    assert_eq!(verified["receipt"], Value::Null);
    assert!(
        bounded.host().drafts.is_empty(),
        "budget refusal persisted a draft"
    );
    assert!(bounded.close(opened["pptx_id"].as_str().unwrap()));
    assert!(bounded
        .call("open_pptx", json!({"source": "source"}))
        .is_ok());

    // A result over budget refuses before the commit too.
    let mut bounded = SlidesToolServer::new(
        host(),
        SlidesToolLimits {
            max_result_bytes: 8 * 1024,
            ..Default::default()
        },
    );
    bounded.host_mut().checkpoint = Some(Ok(true));
    let opened = open(&mut bounded);
    // A hundred new objects: the receipt names each in created_shapes.
    let boxes: Vec<Value> = (0..RESOURCE_LIMITS.max_transaction_operations)
        .map(|index| {
            json!({"op": "insert_text_box", "part": "ppt/slides/slide2.xml",
                   "rect": {"x": 10.0, "y": 10.0 + index as f64 * 3.0, "width": 60.0,
                            "height": 20.0, "rotation": 0.0},
                   "text": "Box"})
        })
        .collect();
    let refused = bounded
        .call(
            "apply_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "transaction": {
                "base_revision": opened["revision"], "edits": boxes}}),
        )
        .unwrap_err();
    assert_eq!(refused.code, EditSessionErrorCode::ResourceLimit);
    assert!(
        refused.message.contains("result exceeds"),
        "{}",
        refused.message
    );
    let verified = bounded
        .call(
            "verify_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"]}),
        )
        .unwrap();
    assert_eq!(verified["receipt"], Value::Null);
    assert!(
        bounded.host().drafts.is_empty(),
        "budget refusal persisted a draft"
    );
    // Over-long references refuse before anything is published.
    assert!(bounded
        .call(
            "save_pptx",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"],
                   "destination": format!("{}.pptx", "x".repeat(MAX_REFERENCE_BYTES))}),
        )
        .is_err());
    assert!(bounded.host().outputs.is_empty());
}

#[test]
fn operation_request_and_deck_budgets_refuse_before_reading_anything() {
    let mut server = SlidesToolServer::new(
        host(),
        SlidesToolLimits {
            max_operations: 1,
            max_request_bytes: 4096,
            ..Default::default()
        },
    );
    let opened = open(&mut server);
    let anchor = title_anchor(&mut server, &opened);
    let picture = json!({"op": "insert_image_from_asset", "part": "ppt/slides/slide2.xml",
                         "source_ref": "pixel.png", "alt_text": "A red pixel"});
    let request = json!({"pptx_id": opened["pptx_id"], "transaction": {
        "base_revision": opened["revision"],
        "edits": [picture, {"op": "set_text", "anchor": anchor, "text": "Two"}]}});
    assert_eq!(
        server.call("apply_pptx_edits", request).unwrap_err().code,
        EditSessionErrorCode::ResourceLimit
    );
    let request = set_text(&opened, &opened["revision"], &anchor, &"x".repeat(5000));
    assert_eq!(
        server.call("apply_pptx_edits", request).unwrap_err().code,
        EditSessionErrorCode::ResourceLimit
    );
    assert_eq!(server.host().asset_reads, 0);
    let mut limited = SlidesToolServer::new(
        host(),
        SlidesToolLimits {
            max_documents: 1,
            ..Default::default()
        },
    );
    open(&mut limited);
    assert_eq!(
        limited
            .call("open_pptx", json!({"source": "source"}))
            .unwrap_err()
            .code,
        EditSessionErrorCode::ResourceLimit
    );
}

/// Each tool asks the host before it reads a source or picture or
/// publishes a byte.
#[test]
fn authorization_precedes_every_read_and_publication() {
    let mut server = server();
    let opened = open(&mut server);
    let anchor = title_anchor(&mut server, &opened);
    let applied = server
        .call(
            "apply_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "transaction": {
                "base_revision": opened["revision"],
                "edits": [{"op": "set_text", "anchor": anchor, "text": "Pictured"},
                          {"op": "insert_image_from_asset", "part": "ppt/slides/slide2.xml",
                           "source_ref": "pixel.png", "alt_text": "A red pixel"}]}}),
        )
        .unwrap();
    let current = json!({"pptx_id": opened["pptx_id"], "revision": applied["revision"]});
    server.call("verify_pptx_edits", current.clone()).unwrap();
    server.call("save_pptx", current).unwrap();
    assert_eq!(
        server.host().events,
        [
            "authorize open",
            "read source",
            "authorize inspect",
            "authorize apply",
            "read pixel.png",
            "authorize verify",
            "authorize save",
            "write output-v2.pptx",
        ]
    );
}

#[test]
fn denied_missing_corrupt_and_wrong_format_assets_commit_nothing() {
    let mut host = host();
    let mut corrupt = PIXEL_PNG[..16].to_vec();
    corrupt.extend([0; 32]);
    host.assets.insert("corrupt.png".into(), corrupt);
    host.assets.insert(
        "pixel.gif".into(),
        b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec(),
    );
    let mut server = SlidesToolServer::new(host, SlidesToolLimits::default());
    let opened = open(&mut server);
    let anchor = title_anchor(&mut server, &opened);
    // A text edit before the picture: a refusal must undo neither half.
    let batch = |source_ref: &str, alt_text: &str| {
        json!({"pptx_id": opened["pptx_id"], "transaction": {
            "base_revision": opened["revision"],
            "edits": [{"op": "set_text", "anchor": anchor, "text": "Changed"},
                      {"op": "insert_image_from_asset", "part": "ppt/slides/slide2.xml",
                       "source_ref": source_ref, "alt_text": alt_text}]}})
    };
    assert_eq!(
        server
            .intent_for("apply_pptx_edits", &batch("missing.png", "Missing"))
            .unwrap()
            .asset_sources,
        vec!["missing.png".to_string()]
    );
    // A denied picture is never read.
    server.host_mut().deny_assets = true;
    assert_eq!(
        server
            .call("apply_pptx_edits", batch("pixel.png", "A red pixel"))
            .unwrap_err()
            .code,
        EditSessionErrorCode::EditRefused
    );
    assert_eq!(server.host().asset_reads, 0);
    server.host_mut().deny_assets = false;
    // A blank description refuses before anything is read.
    assert!(server
        .call("apply_pptx_edits", batch("pixel.png", " "))
        .unwrap_err()
        .message
        .contains("alt_text"));
    assert_eq!(server.host().asset_reads, 0);
    for (source_ref, refusal) in [
        ("missing.png", "Unknown asset"),
        ("corrupt.png", "could not be read as PNG"),
        ("pixel.gif", "Only PNG and JPEG"),
    ] {
        let failure = server
            .call("apply_pptx_edits", batch(source_ref, "A picture"))
            .unwrap_err();
        assert!(
            failure.message.contains(refusal),
            "{source_ref}: {}",
            failure.message
        );
    }
    assert_eq!(server.host().asset_reads, 3);
    // The opened revision is still current and holds no edit.
    let verified = server
        .call(
            "verify_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"]}),
        )
        .unwrap();
    assert_eq!(verified["receipt"], Value::Null);
}

#[test]
fn audit_failure_after_publication_keeps_the_output_reference() {
    let mut server = server();
    let opened = open(&mut server);
    server.host_mut().fail_audit = true;
    let result = server
        .call(
            "save_pptx",
            json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"]}),
        )
        .unwrap();
    assert_eq!(result["completion_state"], "audit_failed");
    assert_eq!(result["output"]["reference"], "output-v2.pptx");
    assert_eq!(result["audit_error"], "Audit unavailable");
    let failure = server
        .call("open_pptx", json!({"source": "missing"}))
        .unwrap_err();
    assert!(failure.message.contains("audit persistence also failed"));
}

#[test]
fn a_fresh_server_cannot_alias_a_stale_transcripts_handles() {
    let mut first = server();
    let mut second = server();
    let previous = open(&mut first);
    let current = open(&mut second);
    assert_eq!(previous["revision"], current["revision"]);
    assert_ne!(previous["pptx_id"], current["pptx_id"]);
    assert!(second
        .call(
            "save_pptx",
            json!({"pptx_id": previous["pptx_id"], "revision": previous["revision"]}),
        )
        .unwrap_err()
        .message
        .contains("Unknown or closed pptx_id"));
    assert!(second.host().outputs.is_empty());
}

#[test]
fn a_malformed_revision_is_invalid_not_stale() {
    let mut server = server();
    let opened = open(&mut server);
    for hash in ["g".repeat(64), "0".repeat(63), String::new()] {
        let mut revision = opened["revision"].clone();
        revision["content_hash"] = json!(hash);
        let request = json!({"pptx_id": opened["pptx_id"], "revision": revision});
        for tool in ["verify_pptx_edits", "save_pptx"] {
            assert_eq!(
                server.intent_for(tool, &request).unwrap_err().code,
                EditSessionErrorCode::InvalidRequest
            );
            let failure = server.call(tool, request.clone()).unwrap_err();
            assert_eq!(failure.code, EditSessionErrorCode::InvalidRequest);
            assert!(failure.message.contains("64 hexadecimal"));
        }
    }
    assert!(server.host().outputs.is_empty());
}

/// Receipts leave their slide snapshots out, so an edit to a dense slide
/// stays within the default result budget; `changed_slides` names where to
/// inspect the post-state.
#[test]
fn an_edit_to_a_dense_slide_fits_the_default_result_budget() {
    let mut server = server();
    let opened = open(&mut server);
    let boxes: Vec<Value> = (0..80)
        .map(|index| {
            json!({"op": "insert_text_box", "part": "ppt/slides/slide2.xml",
                   "rect": {"x": 10.0 + (index % 10) as f64 * 70.0, "y": 10.0 + (index / 10) as f64 * 45.0,
                            "width": 60.0, "height": 40.0, "rotation": 0.0},
                   "text": format!("Box {index} holds a line of text")})
        })
        .collect();
    let dense = server
        .call(
            "apply_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "transaction": {
                "base_revision": opened["revision"], "edits": boxes}}),
        )
        .unwrap();
    assert_eq!(
        dense["receipt"]["changed_slides"],
        json!(["ppt/slides/slide2.xml"])
    );
    assert!(dense["receipt"].get("after").is_none());
    let anchor = &dense["receipt"]["created_shapes"][0];
    let edited = server
        .call(
            "apply_pptx_edits",
            set_text(&opened, &dense["revision"], anchor, "Renamed"),
        )
        .unwrap();
    assert_eq!(edited["receipt"]["verification"]["passed"], true);
    let current = json!({"pptx_id": opened["pptx_id"], "revision": edited["revision"]});
    let shapes = inspect(
        &mut server,
        &current,
        json!({"kind": "shapes", "slide_part": "ppt/slides/slide2.xml"}),
    );
    assert!(shapes["total"].as_u64().unwrap() > 80);
    let verified = server.call("verify_pptx_edits", current).unwrap();
    assert_eq!(
        verified["receipt"]["changed_slides"],
        json!(["ppt/slides/slide2.xml"])
    );
}

/// The core's search stops at `max_search_hits`; a page of that many hits
/// never claims the search is complete.
#[test]
fn a_capped_search_is_never_complete() {
    let mut server = server();
    let opened = open(&mut server);
    let cap = RESOURCE_LIMITS.max_search_hits;
    let rows: Vec<Vec<String>> = (0..cap / 10 + 1)
        .map(|row| (0..10).map(|column| format!("q{row}-{column}")).collect())
        .collect();
    let inserted = server
        .call(
            "apply_pptx_edits",
            json!({"pptx_id": opened["pptx_id"], "transaction": {
                "base_revision": opened["revision"],
                "edits": [{"op": "insert_table", "part": "ppt/slides/slide2.xml",
                           "rect": {"x": 10.0, "y": 10.0, "width": 600.0, "height": 380.0, "rotation": 0.0},
                           "rows": rows, "header": false}]}}),
        )
        .unwrap();
    let current = json!({"pptx_id": opened["pptx_id"], "revision": inserted["revision"]});
    let mut request = json!({"pptx_id": current["pptx_id"], "revision": current["revision"],
                             "query": {"kind": "find", "text": "q"}, "limit": 100});
    let mut seen = BTreeSet::new();
    loop {
        let page = server.call("inspect_pptx", request.clone()).unwrap();
        for hit in page["items"].as_array().unwrap() {
            assert!(seen.insert(hit.to_string()), "a hit repeats across pages");
        }
        assert_eq!(page["total"], cap);
        if page["next_cursor"].is_null() {
            assert_eq!(page["complete"], false);
            assert!(page["warnings"][0]
                .as_str()
                .unwrap()
                .contains(&format!("{cap} hits")));
            break;
        }
        request["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(seen.len(), cap);
}

/// The recorded workflows every adapter replays, one file per operation
/// family, in file-name order. `examples/record_tool_traces.rs` writes them.
fn recorded_trace_files() -> Vec<Value> {
    let directory =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/slides_tool_traces");
    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
        .collect()
}

/// A host holding the fixture decks and picture assets a trace file names.
fn trace_host(file: &Value) -> Host {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../glassslides-core/fixtures/slides");
    let mut host = Host::default();
    for name in file["sources"].as_array().unwrap() {
        let name = name.as_str().unwrap();
        host.sources
            .insert(name.into(), std::fs::read(fixtures.join(name)).unwrap());
    }
    for (name, bytes) in file["assets"].as_object().unwrap() {
        host.assets
            .insert(name.clone(), serde_json::from_value(bytes.clone()).unwrap());
    }
    host
}

/// Keyless replay: a fresh server under the recorded namespace, fed only the
/// recorded requests and the fixture inputs, returns every recorded result,
/// refusals included, and publishes packages of exactly the recorded
/// revisions.
#[test]
fn every_recorded_trace_replays_exactly_on_a_fresh_server() {
    let files = recorded_trace_files();
    assert_eq!(files.len(), 9, "one trace file per operation family");
    for file in &files {
        let family = file["family"].as_str().unwrap();
        let mut server = SlidesToolServer::with_session_id(
            trace_host(file),
            SlidesToolLimits::default(),
            file["session_id"].as_str().unwrap().into(),
        );
        let recorded: Vec<SlidesToolTrace> =
            serde_json::from_value(file["traces"].clone()).unwrap();
        for trace in &recorded {
            assert_eq!(trace.contract_version, CONTRACT_VERSION);
            let result = server
                .call(&trace.tool, trace.request.clone())
                .unwrap_or_else(|failure| json!({"error": failure}));
            assert_eq!(result, trace.result, "{family}: {} diverged", trace.tool);
        }
        assert_eq!(server.host().traces, recorded, "{family}: audit diverged");
        let saved: Vec<&Value> = recorded
            .iter()
            .filter(|trace| trace.tool == "save_pptx")
            .map(|trace| &trace.result["output"])
            .collect();
        assert!(!saved.is_empty(), "{family} publishes nothing");
        assert_eq!(saved.len(), server.host().outputs.len());
        for output in saved {
            let bytes = &server.host().outputs[output["reference"].as_str().unwrap()];
            assert_eq!(json!(SlidesRevision::of(bytes)), output["revision"]);
        }
    }
}

/// The traces exercise every tool, both ways to open, every inspection kind
/// and every operation the apply schema accepts, each in a call that
/// succeeded.
#[test]
fn the_recorded_traces_cover_every_tool_query_and_operation() {
    let (mut tools, mut opens, mut queries, mut operations) = <(
        BTreeSet<String>,
        BTreeSet<String>,
        BTreeSet<String>,
        BTreeSet<String>,
    )>::default();
    let mut refusals = 0;
    for file in recorded_trace_files() {
        for trace in file["traces"].as_array().unwrap() {
            if trace["result"].get("error").is_some() {
                refusals += 1;
                continue;
            }
            let request = &trace["request"];
            tools.insert(trace["tool"].as_str().unwrap().to_owned());
            if trace["tool"] == "open_pptx" {
                opens.extend(request.as_object().unwrap().keys().cloned());
            }
            if let Some(kind) = request["query"]["kind"].as_str() {
                queries.insert(kind.to_owned());
            }
            for edit in request["transaction"]["edits"]
                .as_array()
                .into_iter()
                .flatten()
            {
                operations.insert(edit["op"].as_str().unwrap().to_owned());
            }
        }
    }
    assert!(refusals >= 1, "no refusal is recorded");
    assert_eq!(
        tools,
        TOOL_NAMES.iter().map(|name| name.to_string()).collect()
    );
    assert_eq!(opens, ["create", "source"].map(String::from).into());
    let catalog = tool_catalog();
    let kinds: BTreeSet<String> = catalog[1]["inputSchema"]["definitions"]["PptxQuery"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|branch| {
            branch["properties"]["kind"]["enum"][0]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(queries, kinds);
    let mut expected = core_operation_tags();
    expected.insert("insert_image_from_asset".into());
    assert_eq!(operations, expected);
}

/// One JSON-RPC request to `mcp`, with its response.
fn rpc(mcp: &mut McpSession<Host>, id: u64, method: &str, params: Value) -> Value {
    mcp.handle(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
        .expect("a request with an id gets a response")
}

#[test]
fn mcp_lifecycle_and_tool_errors_are_protocol_messages() {
    let mut mcp = McpSession::new(server());
    let initialize = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"},
    });
    // Tools wait for the whole handshake; ping does not.
    assert_eq!(
        rpc(&mut mcp, 1, "tools/list", json!({}))["error"]["code"],
        -32002
    );
    assert_eq!(rpc(&mut mcp, 2, "ping", json!({}))["result"], json!({}));
    assert_eq!(
        rpc(
            &mut mcp,
            3,
            "initialize",
            json!({"protocolVersion": "2025-06-18"})
        )["error"]["code"],
        -32602
    );
    // A notification before initialize does not make the session ready.
    assert!(mcp
        .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .is_none());
    assert_eq!(
        rpc(&mut mcp, 4, "tools/list", json!({}))["error"]["code"],
        -32002
    );
    let initialized = rpc(&mut mcp, 5, "initialize", initialize.clone());
    assert_eq!(initialized["id"], 5);
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "glassslides");
    assert!(initialized["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("Native PowerPoint rendering is unverified"));
    assert_eq!(
        rpc(&mut mcp, 6, "initialize", initialize)["error"]["code"],
        -32600
    );
    // Initialized but not yet notified: still no tools.
    assert_eq!(
        rpc(&mut mcp, 7, "tools/list", json!({}))["error"]["code"],
        -32002
    );
    assert!(mcp
        .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .is_none());

    let listed = rpc(&mut mcp, 8, "tools/list", json!({}));
    assert_eq!(listed["result"]["tools"], tool_catalog());
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOL_NAMES);

    // A tool's refusal is a result marked isError, carrying the typed error.
    let refused = rpc(
        &mut mcp,
        9,
        "tools/call",
        json!({"name": "open_pptx", "arguments": {"source": "missing"}}),
    );
    assert!(refused.get("error").is_none(), "{refused}");
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["structuredContent"]["error"]["code"],
        "invalid_document"
    );
    assert_eq!(refused["result"]["content"][0]["text"], "Unknown source");
    let unknown = rpc(
        &mut mcp,
        10,
        "tools/call",
        json!({"name": "open_docx", "arguments": {}}),
    );
    assert_eq!(unknown["result"]["isError"], true);

    // A tool's success carries the same result as text and as structure.
    let opened = rpc(
        &mut mcp,
        11,
        "tools/call",
        json!({"name": "open_pptx", "arguments": {"source": "source"}}),
    );
    let result = &opened["result"];
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["deck"]["slide_count"], 2);
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
    // Each call reached the server and its audit, refused or not.
    let tools: Vec<_> = mcp
        .server()
        .host()
        .traces
        .iter()
        .map(|trace| trace.tool.as_str())
        .collect();
    assert_eq!(tools, ["open_pptx", "open_docx", "open_pptx"]);

    // Protocol misuse is a JSON-RPC error, never a tool call.
    for (message, code) in [
        (
            json!({"jsonrpc": "1.0", "id": 12, "method": "tools/list"}),
            -32600,
        ),
        (json!({"jsonrpc": "2.0", "id": 13}), -32600),
        (
            json!({"jsonrpc": "2.0", "id": 1.5, "method": "tools/list"}),
            -32600,
        ),
        (
            json!({"jsonrpc": "2.0", "id": 14, "method": "resources/list"}),
            -32601,
        ),
        (
            json!({"jsonrpc": "2.0", "id": 15, "method": "tools/call", "params": {}}),
            -32602,
        ),
        (
            json!({"jsonrpc": "2.0", "id": 16, "method": "tools/call",
                   "params": {"name": "open_pptx", "arguments": ["source"]}}),
            -32602,
        ),
    ] {
        let response = mcp.handle(message.clone()).unwrap();
        assert_eq!(response["error"]["code"], code, "{message}");
        assert!(response.get("result").is_none());
    }
    assert_eq!(mcp.server().host().traces.len(), 3);
}

#[test]
fn recovery_checkpoint_binds_exact_bytes_and_refuses_atomically() {
    let mut server = server();
    let opened = open(&mut server);
    let anchor = title_anchor(&mut server, &opened);
    let request = set_text(&opened, &opened["revision"], &anchor, "Recover this title");
    server.host_mut().checkpoint = Some(Err("Recovery storage unavailable".into()));
    assert_eq!(
        server
            .call("apply_pptx_edits", request.clone())
            .unwrap_err()
            .code,
        EditSessionErrorCode::EditRefused
    );
    // The original revision and anchors remain usable after failed persistence.
    server
        .call(
            "verify_pptx_edits",
            json!({"pptx_id": opened["pptx_id"],
                "revision": opened["revision"]}),
        )
        .unwrap();
    assert!(server.host().drafts.is_empty());
    server.host_mut().checkpoint = Some(Ok(true));
    let applied = server.call("apply_pptx_edits", request).unwrap();
    assert_eq!(applied["recovery_available"], true);
    assert_eq!(applied["completion_state"], "edited_not_saved");
    let bytes = &server.host().drafts[0];
    assert_eq!(json!(SlidesRevision::of(bytes)), applied["revision"]);
    SlidesDocument::open(bytes.clone()).unwrap();
    assert!(server.host().outputs.is_empty());
}

#[test]
fn hosts_without_private_recovery_do_not_claim_it() {
    let mut server = server();
    let opened = open(&mut server);
    let anchor = title_anchor(&mut server, &opened);
    let applied = server
        .call(
            "apply_pptx_edits",
            set_text(&opened, &opened["revision"], &anchor, "Unsaved title"),
        )
        .unwrap();
    assert_eq!(applied["recovery_available"], false);
    assert!(server.host().drafts.is_empty());
}
