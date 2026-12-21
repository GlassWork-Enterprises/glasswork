//! The conformance kit: the canonical five-tool workflow as named cases a host
//! integrator runs against their own [`DocxToolHost`]. Enabled only by the
//! `conformance` feature. `scripts/conformance-mcp.py` runs the same cases over
//! MCP stdio, and `glassdocx conformance` runs them against [`MemoryHost`].
//!
//! Fixtures come from [`DocxDocument::create`], and no case reads a clock,
//! the network or the filesystem, so a passing report is the same bytes on
//! every run. A failed case's detail can quote handle ids and tool results,
//! which vary with the host's session namespace. A passing report is
//! conformance evidence for one host, never evidence of external adoption.
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use glassdocx_core::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    tool_catalog, DocxOutputRef, DocxToolAction, DocxToolHost, DocxToolIntent, DocxToolServer,
    DocxToolTrace, McpSession, CONTRACT_VERSION, TOOL_NAMES,
};

/// The reference under which every host must resolve the kit's source fixture.
pub const CONFORMANCE_SOURCE: &str = "conformance-source.docx";

/// Documents the host under test must resolve, by reference, to exactly these bytes.
pub struct ConformanceFixtures {
    pub sources: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceReport {
    pub contract_version: u32,
    pub engine_version: String,
    /// True when every case that is not host-specific passed.
    pub passed: bool,
    pub cases: Vec<ConformanceCaseResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceCaseResult {
    pub name: String,
    /// The case checks a publication policy the reference hosts follow. A
    /// host with another policy can fail it legitimately, so it does not
    /// decide the report's `passed`.
    pub host_specific: bool,
    pub passed: bool,
    /// The first check that failed; null when the case passed.
    pub detail: Option<String>,
}

type Checked = Result<(), String>;
type Case<H> = fn(&mut Kit<'_, H>) -> Checked;
type ServerFactory<'a, H> = dyn FnMut(&ConformanceFixtures) -> DocxToolServer<H> + 'a;

/// Runs every case, then one `corpus:<reference>` case per corpus file.
/// `make_server` is called for each fresh server a case needs; the host it
/// builds must resolve every reference in the fixtures to those bytes. A
/// failing or panicking case is reported, never propagated. A corpus file
/// named [`CONFORMANCE_SOURCE`] fails its case: the kit's fixture takes that
/// reference, so the file would never be tested.
pub fn run_conformance<H: DocxToolHost>(
    corpus: BTreeMap<String, Vec<u8>>,
    make_server: impl FnMut(&ConformanceFixtures) -> DocxToolServer<H>,
) -> ConformanceReport {
    let mut sources = corpus.clone();
    sources.insert(CONFORMANCE_SOURCE.into(), source_fixture());
    let mut kit = Kit {
        fixtures: ConformanceFixtures { sources },
        make_server: Box::new(make_server),
    };
    let cases: [(&str, bool, Case<H>); 9] = [
        ("mcp_lifecycle", false, mcp_lifecycle),
        ("canonical_workflow", false, canonical_workflow),
        ("unknown_fields_refuse", false, unknown_fields_refuse),
        (
            "creation_styles_and_image_sizes",
            false,
            creation_styles_and_image_sizes,
        ),
        ("stale_revision_refused", false, stale_revision_refused),
        (
            "continuation_tokens_bound",
            false,
            continuation_tokens_bound,
        ),
        (
            "oversized_destination_and_host_only_operations_refused",
            false,
            oversized_destination_and_host_only_operations_refused,
        ),
        (
            "handles_do_not_alias_across_servers",
            false,
            handles_do_not_alias_across_servers,
        ),
        (
            "save_never_overwrites_an_existing_output",
            true,
            save_never_overwrites_an_existing_output,
        ),
    ];
    let mut results: Vec<ConformanceCaseResult> = cases
        .iter()
        .map(|(name, host_specific, case)| {
            outcome(name.to_string(), *host_specific, || case(&mut kit))
        })
        .collect();
    for reference in corpus.keys() {
        results.push(outcome(format!("corpus:{reference}"), false, || {
            ensure(reference != CONFORMANCE_SOURCE, || {
                format!("{CONFORMANCE_SOURCE} is reserved for the kit's fixture; rename the file")
            })?;
            corpus_file(&mut kit, reference)
        }));
    }
    ConformanceReport {
        contract_version: CONTRACT_VERSION,
        engine_version: env!("CARGO_PKG_VERSION").into(),
        passed: results.iter().all(|case| case.passed || case.host_specific),
        cases: results,
    }
}

/// The in-memory reference host `glassdocx conformance` runs: it resolves
/// `sources`, refuses a save whose source changed since open, publishes to a
/// new `output-vN.docx` or the named destination, never overwrites an output,
/// and keeps every trace.
#[derive(Debug, Default)]
pub struct MemoryHost {
    pub sources: BTreeMap<String, Vec<u8>>,
    pub outputs: BTreeMap<String, Vec<u8>>,
    pub traces: Vec<DocxToolTrace>,
}
impl DocxToolHost for MemoryHost {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        if intent.action != DocxToolAction::Save {
            return Ok(());
        }
        if let (Some(source), Some(expected)) = (&intent.source, &intent.source_revision) {
            let current = self.sources.get(source).ok_or("Source missing")?;
            if DocxRevision::of(current) != *expected {
                return Err("Source changed outside the session".into());
            }
        }
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.sources
            .get(reference)
            .cloned()
            .ok_or_else(|| "Unknown source".into())
    }
    fn write_output(
        &mut self,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<DocxOutputRef, String> {
        let reference = intent
            .destination
            .clone()
            .unwrap_or_else(|| format!("output-v{}.docx", self.outputs.len() + 2));
        if self.outputs.contains_key(&reference) {
            return Err("Output already exists".into());
        }
        self.outputs.insert(reference.clone(), bytes.to_vec());
        Ok(DocxOutputRef {
            reference,
            revision: DocxRevision::of(bytes),
        })
    }
    fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String> {
        self.traces.push(trace.clone());
        Ok(())
    }
}

struct Kit<'a, H: DocxToolHost> {
    fixtures: ConformanceFixtures,
    make_server: Box<ServerFactory<'a, H>>,
}
impl<H: DocxToolHost> Kit<'_, H> {
    fn server(&mut self) -> DocxToolServer<H> {
        (self.make_server)(&self.fixtures)
    }
}

fn outcome(
    name: String,
    host_specific: bool,
    case: impl FnOnce() -> Checked,
) -> ConformanceCaseResult {
    let detail = match catch_unwind(AssertUnwindSafe(case)) {
        Ok(Ok(())) => None,
        Ok(Err(detail)) => Some(detail),
        Err(panic) => Some(format!(
            "panicked: {}",
            panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("non-text panic payload")
        )),
    };
    ConformanceCaseResult {
        name,
        host_specific,
        passed: detail.is_none(),
        detail,
    }
}

fn source_fixture() -> Vec<u8> {
    let paragraph = |text: &str| DocxNewParagraph {
        text: text.into(),
        style: None,
    };
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![paragraph("First"), paragraph("Second")],
        ..Default::default()
    })
    .expect("the fixed conformance fixture is valid")
    .source_bytes()
    .to_vec()
}

fn ensure(condition: bool, detail: impl FnOnce() -> String) -> Checked {
    if condition {
        Ok(())
    } else {
        Err(detail())
    }
}
fn ok<H: DocxToolHost>(
    server: &mut DocxToolServer<H>,
    tool: &str,
    request: Value,
) -> Result<Value, String> {
    server
        .call(tool, request)
        .map_err(|failure| format!("{tool} failed ({}): {}", code(&failure), failure.message))
}
/// The call must fail; returns the typed error.
fn refused<H: DocxToolHost>(
    server: &mut DocxToolServer<H>,
    tool: &str,
    request: Value,
) -> Result<EditSessionError, String> {
    match server.call(tool, request) {
        Ok(_) => Err(format!("{tool} succeeded; expected a refusal")),
        Err(failure) => Ok(failure),
    }
}
fn refused_with<H: DocxToolHost>(
    server: &mut DocxToolServer<H>,
    tool: &str,
    request: Value,
    expected: EditSessionErrorCode,
) -> Checked {
    let failure = refused(server, tool, request)?;
    ensure(failure.code == expected, || {
        format!(
            "{tool} refused with {}; expected {}",
            code(&failure),
            json!(expected).as_str().unwrap_or_default()
        )
    })
}
fn code(failure: &EditSessionError) -> String {
    json!(failure.code).as_str().unwrap_or_default().to_string()
}
fn open_source<H: DocxToolHost>(server: &mut DocxToolServer<H>) -> Result<Value, String> {
    ok(server, "open_docx", json!({"source": CONFORMANCE_SOURCE}))
}
fn first_page<H: DocxToolHost>(
    server: &mut DocxToolServer<H>,
    opened: &Value,
) -> Result<Value, String> {
    ok(
        server,
        "inspect_docx",
        json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"},"limit":1}),
    )
}
fn set_text<H: DocxToolHost>(
    server: &mut DocxToolServer<H>,
    opened: &Value,
    anchor: &Value,
    text: &str,
) -> Result<Value, String> {
    ok(
        server,
        "apply_docx_edits",
        json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":anchor,"text":text}]}}),
    )
}

fn mcp_lifecycle<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut mcp = McpSession::new(kit.server());
    let mut handle = |message: Value| mcp.handle(message);
    let early = handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
    ensure(
        early.as_ref().is_some_and(|m| m["error"].is_object()),
        || format!("tools/list before initialize was not refused: {early:?}"),
    )?;
    let initialized = handle(
        json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"glassdocx-conformance","version":"1"}}}),
    );
    ensure(
        initialized
            .as_ref()
            .is_some_and(|m| m["result"]["protocolVersion"].is_string()),
        || format!("initialize returned no protocolVersion: {initialized:?}"),
    )?;
    let notified = handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    ensure(notified.is_none(), || {
        format!("notifications/initialized was answered: {notified:?}")
    })?;
    let listed = handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).unwrap_or_default();
    check_catalog(&listed["result"]["tools"])?;
    let missing = handle(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"open_docx","arguments":{"source":"glassdocx-conformance-missing.docx"}}})).unwrap_or_default();
    ensure(missing["result"]["isError"] == true, || {
        format!("a failed tool call was not an isError result: {missing}")
    })
}
/// The five tools in their canonical order; apply advertises the typed
/// operations and never the host-only patch_part.
fn check_catalog(tools: &Value) -> Checked {
    let names: Vec<&str> = tools
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    ensure(names == TOOL_NAMES, || {
        format!("tools/list named {names:?}; expected {TOOL_NAMES:?}")
    })?;
    let schema = tools[2]["inputSchema"].to_string();
    for operation in [
        "set_paragraph_text",
        "replace_text_range",
        "resolve_change",
        "reply_comment",
    ] {
        ensure(schema.contains(operation), || {
            format!("apply_docx_edits schema lacks {operation}")
        })?;
    }
    ensure(!schema.contains("patch_part"), || {
        "apply_docx_edits schema advertises the host-only patch_part".into()
    })
}

fn canonical_workflow<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut server = kit.server();
    let opened = open_source(&mut server)?;
    let page = first_page(&mut server, &opened)?;
    ensure(page["items"][0]["text"] == "First", || {
        format!("first paragraph page was {}", page["items"])
    })?;
    ensure(
        page["complete"] == false
            && page["next_cursor"]
                .as_str()
                .is_some_and(|cursor| cursor.starts_with("v1:1:")),
        || format!("a one-record page did not continue with a v1:1: cursor: {page}"),
    )?;
    let applied = set_text(&mut server, &opened, &page["items"][0]["anchor"], "Edited")?;
    ensure(applied["revision"] != opened["revision"], || {
        "the edit did not change the revision".into()
    })?;
    let request = json!({"docx_id":opened["docx_id"],"revision":applied["revision"]});
    let verified = ok(&mut server, "verify_docx_edits", request.clone())?;
    ensure(
        verified["semantic_verified"] == true && verified["rendered_pages_verified"] == false,
        || format!("verify must state semantic true, rendered false: {verified}"),
    )?;
    let saved = ok(&mut server, "save_docx", request)?;
    ensure(saved["completion_state"] == "saved", || {
        format!("save completed as {}", saved["completion_state"])
    })?;
    ensure(saved["output"]["revision"] == applied["revision"], || {
        "the published revision differs from the edited revision".into()
    })?;
    let reopened = open_source(&mut server)?;
    ensure(reopened["revision"] == opened["revision"], || {
        "saving changed the source document".into()
    })
}

fn unknown_fields_refuse<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut server = kit.server();
    refused_with(
        &mut server,
        "open_docx",
        json!({"source": CONFORMANCE_SOURCE, "surprise": true}),
        EditSessionErrorCode::InvalidRequest,
    )
}

fn creation_styles_and_image_sizes<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut server = kit.server();
    let catalog = tool_catalog();
    let styles = catalog[0]["inputSchema"]["definitions"]["DocxNewParagraph"]["properties"]
        ["style"]["enum"]
        .as_array()
        .cloned()
        .ok_or("open_docx does not advertise the paragraph style enum")?;
    for style in styles {
        ok(
            &mut server,
            "open_docx",
            json!({"create":{"paragraphs":[{"text":"Heading","style":style}]}}),
        )?;
    }
    ok(
        &mut server,
        "open_docx",
        json!({"create":{"paragraphs":[{"text":"Default style"}]}}),
    )?;
    let unknown = refused(
        &mut server,
        "open_docx",
        json!({"create":{"paragraphs":[{"text":"Heading","style":"Heading 1"}]}}),
    )?;
    ensure(unknown.message.contains("Heading1"), || {
        format!(
            "an unknown style did not name the valid one: {}",
            unknown.message
        )
    })?;
    for field in ["width_twips", "height_twips"] {
        let mut asset = json!({"placement":{"kind":"body","after_paragraph":0},"source_ref":"chart.png","format":"png","width_twips":1440,"height_twips":720,"alt_text":"Chart"});
        if let Some(asset) = asset.as_object_mut() {
            asset.remove(field);
        }
        let missing = refused(
            &mut server,
            "open_docx",
            json!({"create":{"paragraphs":[{"text":"Chart"}]},"create_assets":[asset]}),
        )?;
        ensure(missing.message.contains(field), || {
            format!(
                "an image without {field} was refused without naming it: {}",
                missing.message
            )
        })?;
    }
    Ok(())
}

fn stale_revision_refused<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut server = kit.server();
    let opened = open_source(&mut server)?;
    let page = first_page(&mut server, &opened)?;
    set_text(&mut server, &opened, &page["items"][0]["anchor"], "Edited")?;
    refused_with(
        &mut server,
        "inspect_docx",
        json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"structure"}}),
        EditSessionErrorCode::StaleRevision,
    )?;
    refused_with(
        &mut server,
        "save_docx",
        json!({"docx_id":opened["docx_id"],"revision":opened["revision"]}),
        EditSessionErrorCode::StaleRevision,
    )
}

fn continuation_tokens_bound<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut server = kit.server();
    let opened = open_source(&mut server)?;
    let page = first_page(&mut server, &opened)?;
    let mut query = json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"},"limit":1,"cursor":page["next_cursor"]});
    let second = ok(&mut server, "inspect_docx", query.clone())?;
    ensure(
        second["items"][0]["text"] == "Second" && second["complete"] == true,
        || format!("the continuation page was {second}"),
    )?;
    let mut other_query = query.clone();
    other_query["query"] = json!({"kind":"find","text":"Second"});
    refused_with(
        &mut server,
        "inspect_docx",
        other_query,
        EditSessionErrorCode::InvalidRequest,
    )?;
    let other = open_source(&mut server)?;
    let mut other_handle = query.clone();
    other_handle["docx_id"] = other["docx_id"].clone();
    refused(&mut server, "inspect_docx", other_handle)?;
    let mut numeric = query.clone();
    numeric["cursor"] = json!(1);
    refused(&mut server, "inspect_docx", numeric)?;
    let changed = set_text(&mut server, &opened, &page["items"][0]["anchor"], "Updated")?;
    query["revision"] = changed["revision"].clone();
    let moved = refused(&mut server, "inspect_docx", query)?;
    ensure(moved.message.contains("cursor"), || {
        format!(
            "a cursor from an older revision was refused without naming the cursor: {}",
            moved.message
        )
    })
}

fn oversized_destination_and_host_only_operations_refused<H: DocxToolHost>(
    kit: &mut Kit<'_, H>,
) -> Checked {
    let mut server = kit.server();
    let opened = open_source(&mut server)?;
    refused_with(
        &mut server,
        "save_docx",
        json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":"x".repeat(4097)}),
        EditSessionErrorCode::ResourceLimit,
    )?;
    refused_with(
        &mut server,
        "apply_docx_edits",
        json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"patch_part","part":"word/document.xml","xml":"<w:p/>"}]}}),
        EditSessionErrorCode::InvalidRequest,
    )
}

fn handles_do_not_alias_across_servers<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut first = kit.server();
    let mut second = kit.server();
    let previous = open_source(&mut first)?;
    let current = open_source(&mut second)?;
    ensure(previous["revision"] == current["revision"], || {
        "one source opened at two revisions".into()
    })?;
    ensure(previous["docx_id"] != current["docx_id"], || {
        "two servers issued the same docx_id".into()
    })?;
    refused(
        &mut second,
        "save_docx",
        json!({"docx_id":previous["docx_id"],"revision":previous["revision"]}),
    )
    .map(drop)
}

fn save_never_overwrites_an_existing_output<H: DocxToolHost>(kit: &mut Kit<'_, H>) -> Checked {
    let mut server = kit.server();
    let opened = open_source(&mut server)?;
    let page = first_page(&mut server, &opened)?;
    let applied = set_text(&mut server, &opened, &page["items"][0]["anchor"], "Edited")?;
    let request = json!({"docx_id":opened["docx_id"],"revision":applied["revision"]});
    let saved = ok(&mut server, "save_docx", request.clone())?;
    let mut again = request;
    again["destination"] = saved["output"]["reference"].clone();
    refused_with(
        &mut server,
        "save_docx",
        again,
        EditSessionErrorCode::EditRefused,
    )
}

/// A real file opens, pages every query to completion, verifies, and saves an
/// unedited copy with the source's revision.
fn corpus_file<H: DocxToolHost>(kit: &mut Kit<'_, H>, reference: &str) -> Checked {
    let mut server = kit.server();
    let opened = ok(&mut server, "open_docx", json!({"source": reference}))?;
    for kind in [
        "structure",
        "paragraphs",
        "tables",
        "images",
        "image_placements",
        "links",
        "comments",
        "tracked_changes",
        "sections",
        "notes",
        "bookmarks",
        "fields",
    ] {
        let mut query = json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":kind},"limit":100});
        let mut read = 0;
        loop {
            let page = ok(&mut server, "inspect_docx", query.clone())?;
            let items = page["items"].as_array().map_or(0, Vec::len);
            read += items;
            if page["complete"] == true {
                ensure(page["total"] == read, || {
                    format!("{kind} paged {read} of {} records", page["total"])
                })?;
                break;
            }
            ensure(items > 0 && page["next_cursor"].is_string(), || {
                format!("an incomplete {kind} page returned no records or no cursor")
            })?;
            query["cursor"] = page["next_cursor"].clone();
        }
    }
    let request = json!({"docx_id":opened["docx_id"],"revision":opened["revision"]});
    let verified = ok(&mut server, "verify_docx_edits", request.clone())?;
    ensure(verified["semantic_verified"] == true, || {
        format!("verify did not pass: {verified}")
    })?;
    let saved = ok(&mut server, "save_docx", request)?;
    ensure(
        saved["completion_state"] == "saved" && saved["output"]["revision"] == opened["revision"],
        || format!("an unedited save did not publish the source revision: {saved}"),
    )
}
