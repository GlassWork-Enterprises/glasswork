//! Conformance of the five tools as a contract: every error code has a
//! case that produces it, every edit kind applies, re-verifies and
//! publishes through the tools, and the catalog is locked (its committed
//! golden, an output schema every result satisfies, no alias names).
//! Against the real PDFium; a test that finds none prints `Skipping`.
//!
//! After an intended catalog change, re-record `tool-catalog.json` with
//! `GLASSPDF_UPDATE_GOLDENS=1 cargo test -p glasspdf-agent --all-features
//! --test conformance` and read its diff before committing.

#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use glasspdf_agent::conformance::cassettes;
use glasspdf_agent::*;
use glasspdf_core::testing::{
    kinds, representative_document_for, representative_edit, representative_png,
    REPRESENTATIVE_ASSET,
};
use glasspdf_core::{PdfDocument, PdfHooks, PdfPassword, PdfRevision};
use serde_json::{json, Value};

/// Every error code, once. The test first compares this list with the
/// wire names the enum's derived schema lists, so a new code fails it until
/// the code is listed here; `coverage` matches every code, so the new code
/// then does not compile until it names its case.
const CODES: [PdfToolErrorCode; 15] = [
    PdfToolErrorCode::BackendUnavailable,
    PdfToolErrorCode::Malformed,
    PdfToolErrorCode::PasswordRequired,
    PdfToolErrorCode::PasswordIncorrect,
    PdfToolErrorCode::InvalidRequest,
    PdfToolErrorCode::Unsupported,
    PdfToolErrorCode::SignedRewriteRefused,
    PdfToolErrorCode::EncryptedRewriteRefused,
    PdfToolErrorCode::StaleRevision,
    PdfToolErrorCode::LimitExceeded,
    PdfToolErrorCode::Cancelled,
    PdfToolErrorCode::Io,
    PdfToolErrorCode::Backend,
    PdfToolErrorCode::HostRefused,
    PdfToolErrorCode::VerificationFailed,
];

/// Where a code is produced.
enum Coverage {
    /// A committed cassette, which every adapter runs, returns it.
    Cassette(&'static str),
    /// It depends on the host (its password, Stop, storage or policy), so
    /// this suite's host produces it.
    Host,
    /// No call can produce it while PDFium is bound; why.
    NotWithPdfium(&'static str),
}

fn coverage(code: PdfToolErrorCode) -> Coverage {
    match code {
        PdfToolErrorCode::Malformed
        | PdfToolErrorCode::PasswordRequired
        | PdfToolErrorCode::InvalidRequest
        | PdfToolErrorCode::Unsupported
        | PdfToolErrorCode::SignedRewriteRefused
        | PdfToolErrorCode::EncryptedRewriteRefused
        | PdfToolErrorCode::LimitExceeded
        | PdfToolErrorCode::VerificationFailed => Coverage::Cassette("refusals"),
        PdfToolErrorCode::StaleRevision => Coverage::Cassette("stale-refusal"),
        PdfToolErrorCode::PasswordIncorrect
        | PdfToolErrorCode::Cancelled
        | PdfToolErrorCode::Io
        | PdfToolErrorCode::HostRefused => Coverage::Host,
        PdfToolErrorCode::BackendUnavailable => Coverage::NotWithPdfium(
            "every call answers it when PDFium is not bound; each PDFium test prints Skipping \
             on it, which CI fails",
        ),
        PdfToolErrorCode::Backend => Coverage::NotWithPdfium(
            "PDFium failing inside a call it accepted (or an internal encoding failure); no \
             input is known to cause it",
        ),
    }
}

/// A host whose password, Stop, storage and policy a case sets.
#[derive(Default)]
struct ProbeHost {
    sources: BTreeMap<String, Vec<u8>>,
    assets: BTreeMap<String, Vec<u8>>,
    password: Option<String>,
    refuse: bool,
    stop: Arc<Stop>,
    outputs: Vec<Vec<u8>>,
    traces: Vec<PdfToolTrace>,
}

#[derive(Default)]
struct Stop(AtomicBool);

impl PdfHooks for Stop {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl PdfToolHost for ProbeHost {
    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String> {
        if self.refuse {
            return Err(format!("policy refuses {:?}", intent.action));
        }
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.sources
            .get(reference)
            .cloned()
            .ok_or_else(|| format!("storage has no {reference}"))
    }
    fn password(&mut self, _reference: &str) -> Option<PdfPassword> {
        self.password
            .clone()
            .map(|password| PdfPassword::new(password).unwrap())
    }
    fn resolve_asset(&mut self, reference: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
        self.assets
            .get(reference)
            .cloned()
            .ok_or_else(|| format!("no asset {reference}"))
    }
    fn write_output(
        &mut self,
        _intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String> {
        self.outputs.push(bytes.to_vec());
        Ok(PdfOutputRef {
            reference: format!("memory://out/{}", self.outputs.len()),
            revision: PdfRevision::of(bytes),
        })
    }
    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String> {
        self.traces.push(trace.clone());
        Ok(())
    }
    fn hooks(&self) -> Arc<dyn PdfHooks> {
        self.stop.clone()
    }
}

fn probe(host: ProbeHost) -> PdfToolServer<ProbeHost> {
    PdfToolServer::with_session_id(host, PdfToolLimits::default(), "conformance".into())
}

const ENCRYPTED: &str = "memory://encrypted-user.pdf";

/// `open_pdf` of `source` on a host `configure` sets up, or `None`
/// (Skipping) without PDFium.
fn open_on(
    configure: impl FnOnce(&mut ProbeHost),
    source: &str,
) -> Option<(PdfToolServer<ProbeHost>, Result<Value, PdfToolError>)> {
    let mut host = ProbeHost::default();
    host.sources.insert(
        ENCRYPTED.into(),
        common::corpus("generated/encrypted-user.pdf"),
    );
    configure(&mut host);
    let mut server = probe(host);
    let opened = server.call("open_pdf", json!({ "source": source }));
    if matches!(&opened, Err(error) if error.code == PdfToolErrorCode::BackendUnavailable) {
        eprintln!("Skipping conformance case: PDFium is not bound");
        return None;
    }
    Some((server, opened))
}

/// The host-dependent codes, each produced here. A wrong host password
/// never reaches the error or the trace.
fn produce_on_host(code: PdfToolErrorCode) -> Option<PdfToolError> {
    let wrong = "wrong-host-secret-4412";
    let (server, opened) = match code {
        PdfToolErrorCode::PasswordIncorrect => {
            open_on(|host| host.password = Some(wrong.into()), ENCRYPTED)?
        }
        PdfToolErrorCode::Cancelled => open_on(
            |host| {
                host.password = Some("glasspdf".into());
                host.stop.0.store(true, Ordering::SeqCst);
            },
            ENCRYPTED,
        )?,
        PdfToolErrorCode::Io => open_on(|_| {}, "memory://not-in-storage.pdf")?,
        PdfToolErrorCode::HostRefused => open_on(|host| host.refuse = true, ENCRYPTED)?,
        other => panic!("{other:?} is not a host case"),
    };
    let error = opened.unwrap_err();
    let traced = serde_json::to_string(&server.host().traces).unwrap();
    assert!(!traced.contains(wrong) && !error.message.contains(wrong));
    Some(error)
}

/// Each code is produced: by a committed cassette (which the cassette
/// suite proves a live run still returns), by this suite's host, or named
/// as unreachable while PDFium is bound, with the reason.
#[test]
fn every_error_code_is_produced_by_a_conformance_case() {
    let listed: BTreeSet<String> = CODES.iter().map(|code| wire_name(*code)).collect();
    assert_eq!(listed.len(), CODES.len(), "a code is listed twice");
    let mut derived = BTreeSet::new();
    enum_values(
        &json!(schemars::schema_for!(PdfToolErrorCode)),
        &mut derived,
    );
    assert_eq!(
        listed, derived,
        "CODES differs from the PdfToolErrorCode variants"
    );
    let cassettes = cassettes().unwrap();
    for code in CODES {
        let name = serde_json::to_value(code).unwrap();
        match coverage(code) {
            Coverage::Cassette(cassette) => {
                let cassette = cassettes.iter().find(|each| each.name == cassette).unwrap();
                assert!(
                    cassette
                        .steps
                        .iter()
                        .any(|step| step.result["error"]["code"] == name),
                    "cassette {} returns no {name}",
                    cassette.name
                );
            }
            Coverage::Host => {
                let Some(error) = produce_on_host(code) else {
                    return;
                };
                assert_eq!(error.code, code, "{error}");
            }
            Coverage::NotWithPdfium(reason) => assert!(!reason.is_empty()),
        }
    }
}

fn wire_name(code: PdfToolErrorCode) -> String {
    serde_json::to_value(code)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// Every string an `enum` keyword lists anywhere in `schema`.
fn enum_values(schema: &Value, into: &mut BTreeSet<String>) {
    match schema {
        Value::Object(map) => {
            for (key, child) in map {
                if key == "enum" {
                    let names = child.as_array().into_iter().flatten();
                    into.extend(names.filter_map(Value::as_str).map(str::to_owned));
                } else {
                    enum_values(child, into);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| enum_values(item, into)),
        _ => {}
    }
}

/// Every edit kind (the core locks `kinds()` to `PdfOperation`) applies to
/// its representative document through the tools, re-verifies, and
/// publishes exactly the edited revision; every result, a render of the
/// source included, satisfies its tool's output schema.
#[test]
fn every_op_kind_applies_verifies_and_publishes_through_the_tools() {
    let catalog = tool_catalog();
    for kind in kinds() {
        let mut host = ProbeHost::default();
        host.sources.insert(
            "memory://source.pdf".into(),
            representative_document_for(kind),
        );
        host.assets
            .insert(REPRESENTATIVE_ASSET.into(), representative_png());
        let mut server = probe(host);
        let opened = match server.call("open_pdf", json!({"source": "memory://source.pdf"})) {
            Ok(opened) => opened,
            Err(error) if error.code == PdfToolErrorCode::BackendUnavailable => {
                eprintln!("Skipping conformance case: PDFium is not bound");
                return;
            }
            Err(error) => panic!("{kind:?}: {error:?}"),
        };
        let pdf_id = &opened["pdf_id"];
        let rendered = server
            .call(
                "inspect_pdf",
                json!({"pdf_id": pdf_id, "revision": opened["revision"], "query": {"kind": "render", "page": 1, "width_px": 200}}),
            )
            .unwrap_or_else(|error| panic!("{kind:?}: {error:?}"));
        let applied = server
            .call(
                "apply_pdf_edits",
                json!({"pdf_id": pdf_id, "transaction": {"base_revision": opened["revision"], "edits": [representative_edit(kind)]}}),
            )
            .unwrap_or_else(|error| panic!("{kind:?}: {error:?}"));
        assert_eq!(
            applied["receipt"]["verification"]["status"], "passed",
            "{kind:?}: {applied:#}"
        );
        let revision = &applied["revision"];
        let verified = server
            .call(
                "verify_pdf_edits",
                json!({"pdf_id": pdf_id, "revision": revision}),
            )
            .unwrap();
        assert_eq!(verified["status"], "verified", "{kind:?}: {verified:#}");
        let saved = server
            .call("save_pdf", json!({"pdf_id": pdf_id, "revision": revision}))
            .unwrap();
        assert_eq!(saved["completion"], "verified", "{kind:?}: {saved:#}");
        let published = &server.host().outputs[0];
        assert_eq!(json!(PdfRevision::of(published)), *revision, "{kind:?}");
        PdfDocument::open(published.clone()).unwrap();
        for (tool, result) in [opened, rendered, applied, verified, saved]
            .iter()
            .enumerate()
        {
            let problems = schema_problems(&catalog[tool]["outputSchema"], result, "");
            assert!(
                problems.is_empty(),
                "{kind:?} {}: {problems:?}",
                TOOL_NAMES[tool]
            );
        }
    }
}

/// `tool_catalog()` equals the committed `tool-catalog.json`, which a CLI's
/// `tools` output and an MCP `tools/list` are compared with.
#[test]
fn the_catalog_matches_its_committed_golden() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tool-catalog.json");
    let catalog = serde_json::to_string_pretty(&tool_catalog()).unwrap() + "\n";
    if common::updating_goldens() {
        std::fs::write(&path, &catalog).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap();
    let committed: Value = serde_json::from_str(&committed).unwrap();
    let lines = glasspdf_agent::conformance::cassette_diff(
        &[glasspdf_agent::conformance::CassetteStep {
            tool: "tool_catalog".into(),
            request: Value::Null,
            result: committed,
        }],
        &[glasspdf_agent::conformance::CassetteStep {
            tool: "tool_catalog".into(),
            request: Value::Null,
            result: tool_catalog(),
        }],
    );
    assert!(
        lines.is_empty(),
        "tool_catalog() differs from tool-catalog.json:\n  {}\nAfter an intended change, \
         re-record with GLASSPDF_UPDATE_GOLDENS=1 and read the diff.",
        lines.join("\n  ")
    );
}

/// The catalog names exactly the five canonical tools, each with an input
/// and an output schema, and no alias or legacy PDF tool name appears
/// anywhere in it: aliases and canonical names never coexist.
#[test]
fn the_catalog_has_the_five_tools_with_both_schemas_and_no_alias() {
    let catalog = tool_catalog();
    let tools = catalog.as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOL_NAMES);
    for tool in tools {
        for schema in ["inputSchema", "outputSchema"] {
            assert_eq!(tool[schema]["type"], "object", "{} {schema}", tool["name"]);
        }
    }
    // `pdf_edit` as a whole identifier anywhere (a name, an enum value or
    // prose), not inside `apply_pdf_edits`; `inspect` as a whole string
    // value, since descriptions use the word.
    let text = catalog.to_string();
    let identifier = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    for (start, _) in text.match_indices("pdf_edit") {
        let before = start.checked_sub(1).map(|at| text.as_bytes()[at]);
        let after = text.as_bytes().get(start + "pdf_edit".len()).copied();
        assert!(
            before.is_some_and(identifier) || after.is_some_and(identifier),
            "the catalog names pdf_edit: {}",
            &text[start.saturating_sub(80)..(start + 80).min(text.len())]
        );
    }
    assert!(!text.contains("\"inspect\""), "the catalog names inspect");
}

/// Every successful result of every committed cassette, as the tools
/// return it (not normalized), satisfies its tool's output schema. The
/// checker reads `type`, `required`, `properties`, `items`, `enum` and
/// `anyOf` and refuses any other keyword, so a schema it cannot read fails
/// instead of passing unread. The schemas pin keys and their types, not
/// every nested field. The cassettes hold no render (see
/// `glasspdf_agent::conformance`); the every-op-kind case checks one.
#[test]
fn every_cassette_result_satisfies_its_tools_output_schema() {
    let catalog = tool_catalog();
    let mut checked = 0;
    let mut listing = None;
    for cassette in cassettes().unwrap() {
        let Some(run) = common::run(&cassette) else {
            return;
        };
        for (index, (step, (_, result))) in cassette.steps.iter().zip(&run.calls).enumerate() {
            let Some(tool) = TOOL_NAMES.iter().position(|name| *name == step.tool) else {
                continue;
            };
            if result.get("error").is_some() {
                continue;
            }
            let problems = schema_problems(&catalog[tool]["outputSchema"], result, "");
            assert!(
                problems.is_empty(),
                "{} step {index} ({}): {problems:?}",
                cassette.name,
                step.tool
            );
            checked += 1;
            if step.tool == "inspect_pdf" {
                listing = Some(result.clone());
            }
        }
    }
    assert!(checked >= 20, "only {checked} results checked");
    // The checker fails what it should.
    let open = &catalog[0]["outputSchema"];
    assert!(!schema_problems(open, &json!({}), "").is_empty());
    let mut listing = listing.expect("a cassette inspects");
    listing.as_object_mut().unwrap().remove("total");
    let problems = schema_problems(&catalog[1]["outputSchema"], &listing, "");
    assert!(
        problems.len() == 1 && problems[0].starts_with("/: matches no anyOf option"),
        "{problems:?}"
    );
    let unreadable = json!({"type": "object", "minProperties": 1});
    assert_eq!(
        schema_problems(&unreadable, &json!({}), ""),
        ["/: unread schema keyword minProperties"]
    );
}

/// Where `value` breaks `schema`, by JSON pointer.
fn schema_problems(schema: &Value, value: &Value, pointer: &str) -> Vec<String> {
    let at = if pointer.is_empty() { "/" } else { pointer };
    let mut problems = Vec::new();
    let Some(schema) = schema.as_object() else {
        return vec![format!("{at}: the schema is not an object")];
    };
    for keyword in schema.keys() {
        if ![
            "type",
            "required",
            "properties",
            "items",
            "enum",
            "anyOf",
            "description",
        ]
        .contains(&keyword.as_str())
        {
            problems.push(format!("{at}: unread schema keyword {keyword}"));
        }
    }
    if let Some(types) = schema.get("type") {
        let types: Vec<&str> = match types {
            Value::String(one) => vec![one.as_str()],
            Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let actual = match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(number) if number.is_u64() || number.is_i64() => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        let accepted =
            types.contains(&actual) || (actual == "integer" && types.contains(&"number"));
        if !accepted {
            problems.push(format!("{at}: {actual} is not {types:?}"));
            return problems;
        }
    }
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        let failures: Vec<Vec<String>> = options
            .iter()
            .map(|option| schema_problems(option, value, pointer))
            .collect();
        if failures.iter().all(|failed| !failed.is_empty()) {
            problems.push(format!("{at}: matches no anyOf option: {failures:?}"));
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.contains(value) {
            problems.push(format!("{at}: {value} is not one of {allowed:?}"));
        }
    }
    if let Some(object) = value.as_object() {
        for key in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let key = key.as_str().unwrap_or_default();
            if !object.contains_key(key) {
                problems.push(format!("{at}: missing {key}"));
            }
        }
        for (key, property) in schema
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(child) = object.get(key) {
                problems.extend(schema_problems(
                    property,
                    child,
                    &format!("{pointer}/{key}"),
                ));
            }
        }
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (index, item) in array.iter().enumerate() {
            problems.extend(schema_problems(items, item, &format!("{pointer}/{index}")));
        }
    }
    problems
}
