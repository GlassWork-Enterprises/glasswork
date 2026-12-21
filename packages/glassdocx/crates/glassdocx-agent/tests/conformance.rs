//! The conformance kit's cases run here exactly as an integrator runs them
//! (`glassdocx_agent::conformance::run_conformance`). The tests below it check
//! what only this reference host can observe: its outputs, traces, a denied
//! save, a changed source, audit failure and configured limits.
use glassdocx_agent::conformance::{run_conformance, ConformanceReport, MemoryHost};
use glassdocx_agent::*;
use glassdocx_core::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The kit's reference host plus the two faults these tests inject.
#[derive(Default)]
struct Host {
    inner: MemoryHost,
    deny_save: bool,
    fail_audit: bool,
}
impl DocxToolHost for Host {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        if self.deny_save && intent.action == DocxToolAction::Save {
            return Err("Save capability denied".into());
        }
        self.inner.authorize(intent)
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.inner.resolve_source(reference)
    }
    fn write_output(
        &mut self,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<DocxOutputRef, String> {
        self.inner.write_output(intent, bytes)
    }
    fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String> {
        if self.fail_audit {
            return Err("Audit unavailable".into());
        }
        self.inner.record_trace(trace)
    }
}
fn host_with(sources: BTreeMap<String, Vec<u8>>) -> Host {
    Host {
        inner: MemoryHost {
            sources,
            ..Default::default()
        },
        ..Default::default()
    }
}
fn server() -> DocxToolServer<Host> {
    let source = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![
            DocxNewParagraph {
                text: "First".into(),
                style: None,
            },
            DocxNewParagraph {
                text: "Second".into(),
                style: None,
            },
        ],
        ..Default::default()
    })
    .unwrap();
    let sources = BTreeMap::from([("source".to_string(), source.source_bytes().to_vec())]);
    DocxToolServer::new(host_with(sources), Default::default())
}
fn edit(server: &mut DocxToolServer<Host>) -> (Value, Value) {
    let opened = server
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    let page=server.call("inspect_docx",json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"},"limit":1})).unwrap();
    let applied=server.call("apply_docx_edits",json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":page["items"][0]["anchor"],"text":"Edited"}]}})).unwrap();
    (opened, applied)
}

const KIT_CASES: [&str; 9] = [
    "mcp_lifecycle",
    "canonical_workflow",
    "unknown_fields_refuse",
    "creation_styles_and_image_sizes",
    "stale_revision_refused",
    "continuation_tokens_bound",
    "oversized_destination_and_host_only_operations_refused",
    "handles_do_not_alias_across_servers",
    "save_never_overwrites_an_existing_output",
];
fn run_kit(deny_save: bool) -> ConformanceReport {
    run_conformance(BTreeMap::new(), |fixtures| {
        let mut host = host_with(fixtures.sources.clone());
        host.deny_save = deny_save;
        DocxToolServer::new(host, Default::default())
    })
}

#[test]
fn every_kit_case_passes_against_the_reference_host() {
    let report = run_kit(false);
    let names: Vec<&str> = report.cases.iter().map(|case| case.name.as_str()).collect();
    assert_eq!(names, KIT_CASES, "a kit case was added, renamed or dropped");
    for case in &report.cases {
        assert!(case.passed, "{}: {:?}", case.name, case.detail);
        assert_eq!(case.detail, None);
        assert_eq!(
            case.host_specific,
            case.name == "save_never_overwrites_an_existing_output"
        );
    }
    assert!(report.passed);
    assert_eq!(report.contract_version, CONTRACT_VERSION);
    assert_eq!(report.engine_version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn a_host_that_denies_publication_fails_those_cases_and_finishes_the_run() {
    let report = run_kit(true);
    assert_eq!(report.cases.len(), KIT_CASES.len());
    let failed: Vec<(&str, &str)> = report
        .cases
        .iter()
        .filter(|case| !case.passed)
        .map(|case| (case.name.as_str(), case.detail.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(
        failed,
        [
            (
                "canonical_workflow",
                "save_docx failed (edit_refused): Save capability denied"
            ),
            (
                "save_never_overwrites_an_existing_output",
                "save_docx failed (edit_refused): Save capability denied"
            ),
        ]
    );
    assert!(!report.passed);
}

/// A corpus file cannot take the fixture's reference: its case fails instead
/// of passing on the kit's own bytes.
#[test]
fn a_corpus_file_named_like_the_fixture_fails_its_case() {
    let corpus = BTreeMap::from([(
        glassdocx_agent::conformance::CONFORMANCE_SOURCE.to_string(),
        vec![1],
    )]);
    let report = run_conformance(corpus, |fixtures| {
        DocxToolServer::new(host_with(fixtures.sources.clone()), Default::default())
    });
    let corpus_case = report.cases.last().unwrap();
    assert_eq!(corpus_case.name, "corpus:conformance-source.docx");
    assert_eq!(
        corpus_case.detail.as_deref(),
        Some("conformance-source.docx is reserved for the kit's fixture; rename the file")
    );
    assert!(report.cases[..KIT_CASES.len()]
        .iter()
        .all(|case| case.passed));
    assert!(!report.passed);
}

/// A kit source is only the fixture's reference; a missing one fails every
/// case that opens it and says which call failed.
#[test]
fn a_host_that_cannot_resolve_the_fixture_reports_the_failed_open() {
    let report = run_conformance(BTreeMap::new(), |_| {
        DocxToolServer::new(Host::default(), Default::default())
    });
    let workflow = report
        .cases
        .iter()
        .find(|case| case.name == "canonical_workflow")
        .unwrap();
    assert_eq!(
        workflow.detail.as_deref(),
        Some("open_docx failed (invalid_document): Unknown source")
    );
    assert!(!report.passed);
    assert!(report
        .cases
        .iter()
        .any(|case| case.name == "mcp_lifecycle" && case.passed));
}

/// A host that panics fails the case it panicked in; the run still finishes.
#[test]
fn a_panicking_host_fails_that_case_and_finishes_the_run() {
    struct Panicking(MemoryHost);
    impl DocxToolHost for Panicking {
        fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
            assert!(
                intent.action != DocxToolAction::Verify,
                "host bug in authorize"
            );
            self.0.authorize(intent)
        }
        fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
            self.0.resolve_source(reference)
        }
        fn write_output(
            &mut self,
            intent: &DocxToolIntent,
            bytes: &[u8],
        ) -> Result<DocxOutputRef, String> {
            self.0.write_output(intent, bytes)
        }
        fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String> {
            self.0.record_trace(trace)
        }
    }
    let report = run_conformance(BTreeMap::new(), |fixtures| {
        let host = MemoryHost {
            sources: fixtures.sources.clone(),
            ..Default::default()
        };
        DocxToolServer::new(Panicking(host), Default::default())
    });
    assert_eq!(report.cases.len(), KIT_CASES.len());
    let failed: Vec<&str> = report
        .cases
        .iter()
        .filter(|case| !case.passed)
        .map(|case| case.detail.as_deref().unwrap())
        .collect();
    assert_eq!(failed, ["panicked: host bug in authorize"]);
}

#[test]
fn canonical_workflow_publishes_the_edit_and_replays_every_versioned_trace() {
    let mut server = server();
    let original = server.host().inner.sources["source"].clone();
    let (opened, applied) = edit(&mut server);
    let request = json!({"docx_id":opened["docx_id"],"revision":applied["revision"]});
    server.call("verify_docx_edits", request.clone()).unwrap();
    server.call("save_docx", request).unwrap();
    assert_eq!(server.host().inner.sources["source"], original);
    let reopened =
        DocxDocument::open(server.host().inner.outputs["output-v2.docx"].clone()).unwrap();
    assert_eq!(reopened.descriptor().paragraphs[0].text, "Edited");
    let mut replay = DocxToolServer::with_session_id(
        host_with(server.host().inner.sources.clone()),
        Default::default(),
        server.session_id().to_string(),
    );
    for trace in &server.host().inner.traces {
        assert_eq!(trace.contract_version, CONTRACT_VERSION);
        assert_eq!(
            replay.call(&trace.tool, trace.request.clone()).unwrap(),
            trace.result
        );
    }
    assert_eq!(server.host().inner.outputs, replay.host().inner.outputs);
}
#[test]
fn denied_publication_and_a_changed_source_never_write() {
    let mut server = server();
    let (opened, applied) = edit(&mut server);
    let save = json!({"docx_id":opened["docx_id"],"revision":applied["revision"]});
    server.call("verify_docx_edits", save.clone()).unwrap();
    server.host_mut().deny_save = true;
    assert!(server.call("save_docx", save.clone()).is_err());
    assert!(server.host().inner.outputs.is_empty());
    server.host_mut().deny_save = false;
    server
        .host_mut()
        .inner
        .sources
        .insert("source".into(), vec![1]);
    assert!(server.call("save_docx", save).is_err());
    assert!(server.host().inner.outputs.is_empty());
}
/// The kit sees only the refusal; this host also shows nothing was published.
#[test]
fn a_handle_from_another_server_never_publishes() {
    let mut first = server();
    let mut second = server();
    let previous = first.call("open_docx", json!({"source":"source"})).unwrap();
    second
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    assert!(second
        .call(
            "save_docx",
            json!({"docx_id":previous["docx_id"],"revision":previous["revision"]})
        )
        .is_err());
    assert!(second.host().inner.outputs.is_empty());
}
#[test]
fn a_refused_call_is_still_traced() {
    let mut server = server();
    assert!(server
        .call("open_docx", json!({"source":"source","surprise":true}))
        .is_err());
    assert_eq!(server.host().inner.traces.len(), 1);
}

#[test]
fn creation_schema_names_runtime_styles_and_requires_image_dimensions() {
    let catalog = tool_catalog();
    let definitions = &catalog[0]["inputSchema"]["definitions"];
    assert!(
        definitions["DocxCreateContent"]["properties"]["title"]["description"]
            .as_str()
            .unwrap()
            .contains("leading Title paragraph")
    );
    let style = &definitions["DocxNewParagraph"]["properties"]["style"];
    let allowed: Vec<Value> = BUILT_IN_STYLES
        .iter()
        .map(|style| json!(style))
        .chain(std::iter::once(Value::Null))
        .collect();
    assert_eq!(style["enum"], json!(allowed));

    let required = definitions["DocxCreateAsset"]["required"]
        .as_array()
        .unwrap();
    for field in ["width_twips", "height_twips"] {
        assert!(
            required.contains(&json!(field)),
            "{field} must be advertised"
        );
        let mut asset = json!({"placement":{"kind":"body","after_paragraph":0},"source_ref":"chart.png","format":"png","width_twips":1440,"height_twips":720,"alt_text":"Chart"});
        asset.as_object_mut().unwrap().remove(field);
        let error = serde_json::from_value::<OpenDocxRequest>(
            json!({"create":{"paragraphs":[{"text":"Chart"}]},"create_assets":[asset]}),
        )
        .unwrap_err();
        assert!(error.to_string().contains(field));
    }
}

#[test]
fn creation_fields_nest_inside_create_and_reads_need_a_handle() {
    let catalog = tool_catalog();
    let create = &catalog[0]["inputSchema"]["properties"]["create"];
    assert!(
        create["description"]
            .as_str()
            .unwrap_or_default()
            .contains("inside this object"),
        "{create}"
    );
    let open = catalog[0]["description"].as_str().unwrap();
    for field in serde_json::to_value(DocxCreateContent::default())
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
    {
        assert!(open.contains(field.as_str()), "open_docx omits {field}");
    }
    assert!(catalog[1]["description"]
        .as_str()
        .unwrap()
        .contains("a file path is not a handle"));
    assert!(catalog[2]["description"]
        .as_str()
        .unwrap()
        .contains("Edits apply in order"));
}

#[test]
fn tables_say_where_a_cells_anchor_comes_from() {
    let catalog = tool_catalog();
    let tables = catalog[1]["inputSchema"]["definitions"]["DocxQuery"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|variant| variant["properties"]["kind"]["enum"] == json!(["tables"]))
        .expect("a tables query variant");
    let description = tables["description"].as_str().unwrap_or_default();
    assert!(
        description.contains("paragraph_ordinals") && description.contains("paragraphs"),
        "{tables}"
    );
}

/// The kit accepts any pre-initialize error and protocol version; this
/// server's own lifecycle uses these exact ones.
#[test]
fn mcp_lifecycle_uses_the_documented_code_and_protocol_version() {
    let mut mcp = McpSession::new(server());
    assert_eq!(
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .unwrap()["error"]["code"],
        -32002
    );
    let initialized=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
}
#[test]
fn result_budget_and_audit_failure_are_explicit() {
    let mut server = server();
    let opened = server
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    server.host_mut().fail_audit = true;
    let result = server
        .call(
            "save_docx",
            json!({"docx_id":opened["docx_id"],"revision":opened["revision"]}),
        )
        .unwrap();
    assert_eq!(result["completion_state"], "audit_failed");
    assert_eq!(result["output"]["reference"], "output-v2.docx");
    let host = Host::default();
    let mut bounded = DocxToolServer::new(
        host,
        DocxToolLimits {
            max_documents: 0,
            ..Default::default()
        },
    );
    assert_eq!(
        bounded
            .call("open_docx", json!({"create":{}}))
            .unwrap_err()
            .code,
        GlassDocxErrorCode::ResourceLimit
    );
}

#[test]
fn metadata_is_counted_and_failed_apply_budgets_leave_the_handle_unchanged() {
    let initial = server();
    let bytes = initial.host().inner.sources["source"].clone();
    let document = DocxDocument::open(bytes.clone()).unwrap();
    // Retained accounting covers every byte a handle holds: the live
    // revision — source bytes AND the parsed descriptor the handle owns —
    // its bounded session history, the pinned replay base, and retained
    // transaction/receipt metadata. The descriptor is a field on
    // `DocxDocument`, not a per-inspection rebuild, so it is counted; this
    // test is what stops it from quietly dropping out of the budget again.
    let open_size = bytes.len() + serde_json::to_vec(document.descriptor()).unwrap().len();
    let mut host = Host::default();
    host.inner.sources.insert("source".into(), bytes);
    let mut bounded = DocxToolServer::new(
        host,
        DocxToolLimits {
            max_retained_bytes: open_size - 1,
            ..Default::default()
        },
    );
    assert_eq!(
        bounded
            .call("open_docx", json!({"source":"source"}))
            .unwrap_err()
            .code,
        GlassDocxErrorCode::ResourceLimit
    );
    let mut host = Host::default();
    host.inner
        .sources
        .insert("source".into(), document.source_bytes().to_vec());
    let mut bounded = DocxToolServer::new(
        host,
        DocxToolLimits {
            max_retained_bytes: open_size,
            ..Default::default()
        },
    );
    let opened = bounded
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    let request = json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":document.descriptor().paragraphs[0].anchor,"text":"Changed"}]}});
    assert_eq!(
        bounded.call("apply_docx_edits", request).unwrap_err().code,
        GlassDocxErrorCode::ResourceLimit
    );
    let inspected = bounded.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"}})).unwrap();
    assert_eq!(inspected["items"][0]["text"], "First");
    assert!(bounded.close(opened["docx_id"].as_str().unwrap()));
    assert!(bounded
        .call("open_docx", json!({"source":"source"}))
        .is_ok());
}

#[test]
fn result_limits_and_destination_limits_refuse_before_mutation_or_publication() {
    let host = server().host().inner.sources.clone();
    let mut bounded = DocxToolServer::new(
        host_with(host),
        DocxToolLimits {
            max_result_bytes: 8192,
            ..Default::default()
        },
    );
    let opened = bounded
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    let page = bounded.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"}})).unwrap();
    let result = bounded.call("apply_docx_edits", json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":page["items"][0]["anchor"],"text":"x".repeat(20_000)}]}}));
    assert_eq!(result.unwrap_err().code, GlassDocxErrorCode::ResourceLimit);
    assert!(bounded
        .call(
            "verify_docx_edits",
            json!({"docx_id":opened["docx_id"],"revision":opened["revision"]})
        )
        .is_ok());
    assert!(bounded.call("save_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":"x".repeat(4097)})).is_err());
    assert!(bounded.host().inner.outputs.is_empty());
    let schema = tool_catalog()[2]["inputSchema"].to_string();
    assert!(!schema.contains("patch_part"));
    assert!(bounded.call("apply_docx_edits", json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"patch_part","part":"word/document.xml","xml":"<w:p/>"}]}})).is_err());
}

#[test]
fn comment_inspection_reports_incomplete_thread_metadata_instead_of_an_empty_success() {
    let created = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Comment target".into(),
            style: None,
        }],
        ..Default::default()
    })
    .unwrap();
    let (document, _) = created.apply(&DocxTransaction {
        base_revision: Some(created.revision().clone()), track_changes: false,
        author: Some("Tester".into()), date: Some("2026-09-18T00:00:00Z".into()),
        edits: vec![DocxOperation::AddComment { anchor: created.descriptor().paragraphs[0].anchor.clone(), text: "Thread".into() }, DocxOperation::PatchPart {
            part: "word/commentsExtended.xml".into(),
            xml: r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"><w15:commentEx w15:paraId="MISSING" w15:paraIdParent="NO_PARENT"/></w15:commentsEx>"#.into(),
        }],
    }).unwrap();
    let warning = document
        .descriptor()
        .comment_thread_warning
        .clone()
        .unwrap();
    let mut host = Host::default();
    host.inner
        .sources
        .insert("source".into(), document.source_bytes().to_vec());
    let mut server = DocxToolServer::new(host, Default::default());
    let opened = server
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    assert!(opened["warnings"]
        .as_array()
        .unwrap()
        .contains(&json!(warning)));
    let page = server.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"comments"}})).unwrap();
    assert_eq!(page["warnings"], json!([warning]));
    assert_eq!(page["items"][0]["text"], "Thread");
}

/// The four typed queries page like the others, return the core's own
/// records, and their cursors are bound to handle, revision and query.
#[test]
fn typed_inspection_queries_page_with_cursors_bound_to_handle_revision_and_query() {
    let sections = include_bytes!("../../glassdocx-core/fixtures/docx/sections.docx").to_vec();
    let notes = include_bytes!("../../glassdocx-core/fixtures/docx/notes-fields.docx").to_vec();
    let mut host = Host::default();
    host.inner
        .sources
        .insert("sections".into(), sections.clone());
    host.inner.sources.insert("notes".into(), notes.clone());
    let mut server = DocxToolServer::new(host, Default::default());
    let read = |bytes: &[u8], kind: &str| -> Value {
        let document = DocxDocument::open(bytes.to_vec()).unwrap();
        match kind {
            "sections" => json!(document.sections().unwrap()),
            "notes" => json!(document.notes().unwrap()),
            "bookmarks" => json!(document.bookmarks().unwrap()),
            "fields" => json!(document.fields().unwrap()),
            _ => unreachable!(),
        }
    };
    for (source, bytes, kind, total) in [
        ("sections", &sections, "sections", 3),
        ("notes", &notes, "notes", 3),
        ("notes", &notes, "bookmarks", 3),
        ("notes", &notes, "fields", 11),
    ] {
        let opened = server.call("open_docx", json!({"source":source})).unwrap();
        let mut query = json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":kind},"limit":1});
        let mut items = Vec::new();
        let mut cursors = Vec::new();
        loop {
            let page = server.call("inspect_docx", query.clone()).unwrap();
            assert_eq!(page["total"], total, "{kind}");
            assert_eq!(page["items"].as_array().unwrap().len(), 1, "{kind}");
            items.extend(page["items"].as_array().unwrap().iter().cloned());
            if page["complete"] == true {
                assert!(page["next_cursor"].is_null());
                break;
            }
            let cursor = page["next_cursor"].as_str().unwrap().to_string();
            assert!(
                cursor.starts_with(&format!("v1:{}:", items.len())),
                "{cursor}"
            );
            cursors.push(cursor.clone());
            query["cursor"] = json!(cursor);
        }
        assert_eq!(Value::Array(items), read(bytes, kind), "{kind}");

        // The first continuation token refuses another query, handle or revision.
        let mut resumed = query.clone();
        resumed["cursor"] = json!(cursors[0]);
        assert!(server.call("inspect_docx", resumed.clone()).is_ok());
        let mut other_query = resumed.clone();
        other_query["query"] = json!({"kind": if kind == "notes" { "bookmarks" } else { "notes" }});
        assert_eq!(
            server.call("inspect_docx", other_query).unwrap_err().code,
            GlassDocxErrorCode::InvalidRequest,
            "{kind}"
        );
        let other = server.call("open_docx", json!({"source":source})).unwrap();
        let mut other_handle = resumed.clone();
        other_handle["docx_id"] = other["docx_id"].clone();
        assert!(server.call("inspect_docx", other_handle).is_err(), "{kind}");
        let paragraph = server
            .call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"find","text":"Closing paragraph"}}))
            .unwrap()["items"][0]["anchor"]
            .clone();
        let edited = server.call("apply_docx_edits", json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":paragraph,"text":"Closing paragraph, edited."}]}})).unwrap();
        let mut other_revision = resumed.clone();
        other_revision["revision"] = edited["revision"].clone();
        assert!(
            server
                .call("inspect_docx", other_revision)
                .unwrap_err()
                .message
                .contains("cursor"),
            "{kind}"
        );
    }

    // Field results and header inheritance come with what they do not claim.
    let opened = server.call("open_docx", json!({"source":"notes"})).unwrap();
    let fields = server.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"fields"}})).unwrap();
    assert!(fields["warnings"][0]
        .as_str()
        .unwrap()
        .contains("never recomputes"));
    let sections = server.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"sections"}})).unwrap();
    assert!(sections["warnings"][0]
        .as_str()
        .unwrap()
        .contains("ECMA-376 17.10"));
    assert_eq!(
        sections["items"][0]["footers"][0]["text"],
        "Page  PAGE 1 of  NUMPAGES 1"
    );
}

/// open_docx hands the agent the core's limitations before any edit.
#[test]
fn open_docx_lists_what_the_document_refuses_before_any_edit() {
    // The corpus declares Word 2010 compatibility, so replies refuse in each.
    let cases: [(&str, &[&str]); 3] = [
        (
            "sections.docx",
            &[
                "first_page_header_footer",
                "even_page_header_footer",
                "multiple_sections",
                "legacy_comment_compatibility",
            ],
        ),
        (
            "letterhead.docx",
            &["rich_default_footer", "legacy_comment_compatibility"],
        ),
        ("report.docx", &["legacy_comment_compatibility"]),
    ];
    let mut host = Host::default();
    for (name, _) in cases {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../glassdocx-core/fixtures/docx")
            .join(name);
        host.inner
            .sources
            .insert(name.into(), std::fs::read(path).unwrap());
    }
    let mut server = DocxToolServer::new(host, Default::default());
    for (name, codes) in cases {
        let opened = server.call("open_docx", json!({"source":name})).unwrap();
        assert_eq!(opened["contract_version"], CONTRACT_VERSION);
        assert_eq!(opened["limitations_complete"], true, "{name}");
        let listed: Vec<&str> = opened["limitations"]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: open_docx carries no limitations"))
            .iter()
            .map(|limitation| limitation["code"].as_str().unwrap())
            .collect();
        assert_eq!(listed, codes, "{name}");
        assert!(
            opened["limitations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|limitation| !limitation["detail"].as_str().unwrap().is_empty()),
            "{name}"
        );
    }
}

#[test]
fn verification_refusal_keeps_the_failed_step_and_expected_values() {
    let source =
        include_bytes!("../../glassdocx-core/fixtures/docx/native-word/table-roundtrip.docx")
            .to_vec();
    let mut server = DocxToolServer::new(
        host_with(BTreeMap::from([("source".into(), source)])),
        Default::default(),
    );
    let opened = server
        .call("open_docx", json!({"source":"source"}))
        .unwrap();
    let inspected = server.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"}})).unwrap();
    let anchor = &inspected["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["in_table"] == true)
        .unwrap()["anchor"];
    let error = server.call("apply_docx_edits", json!({"docx_id":opened["docx_id"],"transaction":{
        "base_revision":opened["revision"],"edits":[
            {"op":"edit_table","anchor":anchor,"action":{"kind":"set_column_widths","widths_twips":[3610,1810,1810]}},
            {"op":"edit_table","anchor":anchor,"action":{"kind":"set_column_widths","widths_twips":[3620,1820,1820]}}
        ]}})).unwrap_err();
    assert_eq!(error.code, EditSessionErrorCode::VerificationFailed);
    assert!(
        error.message.contains("step 1 (edit_table)"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("expected grid [3610, 1810, 1810]"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("subsequent transaction"),
        "{}",
        error.message
    );
    // A refused verification cannot advance the handle's revision.
    server.call("inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"structure"}})).unwrap();
}
