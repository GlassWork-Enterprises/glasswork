//! Keyless conformance cassettes, the `conformance` feature. A cassette is
//! a scripted sequence of tool calls and the results the canonical
//! [`PdfToolServer`](crate::PdfToolServer) returns for them, recorded
//! against the SDK corpus with no model and no key. Any adapter that can
//! make a tool call runs the same cassettes: this crate's tests call the
//! server directly, and a host adapter (GlassWork's, the CLI's filesystem
//! host, an MCP session) passes its own `call`. The adapter's host must:
//!
//! - resolve each reference in [`CassetteHost::sources`] to the corpus file
//!   it names, a path under `glasspdf-core`'s `fixtures/pdf/` (GlassWork's
//!   locked host copy has the same layout), and resolve nothing else;
//! - return [`CassetteHooks`] from `PdfToolHost::hooks`, one instance per
//!   cassette run, so the dates and `/NM` ids a write stamps are the
//!   cassette's, never normalized;
//! - use [`Cassette::session_id`] as the server's handle namespace, give
//!   no password, advertise no OCR and authorize every call.
//!
//! One kind of value is normalized, because no host hook reaches it: the
//! identity of a revision PDFium wrote. PDFium stamps a random trailer
//! `/ID` on every save, so two saves of the same edit differ in those
//! bytes alone, and so do their content hashes; and a write's byte size is
//! the PDFium build's (measured: one redaction rebuild is 1,166 bytes under
//! one build and 1,173 under another, while every other cassette's sizes
//! agree). Each written revision (`{"byte_size", "content_hash"}`) becomes
//! the string `written-revision-N`, and a bare `content_hash` naming one
//! becomes the same string, numbered by first appearance in serialized
//! order (steps in order, keys sorted within each result), which keeps
//! which revision each call names and returns. Opened sources' revisions
//! stay literal. Search boxes and highlight geometry derived from text
//! allow 0.5 PDF point per coordinate: the Base14 corpus fonts are not
//! embedded and PDFium's macOS/Linux substitutes differ by up to 0.372pt.
//! Requests, other geometry, text, dates and ids compare exactly.
//!
//! No cassette renders a page: a render's PNG is the PDFium build's
//! pixels and would need a second normalization. An adapter that maps
//! renders (an MCP session's image content) tests that mapping with a case
//! of its own.
//!
//! A request refers to an earlier result with `{"$ref": "<step>/<json
//! pointer>"}` (steps count from 0), for example `{"$ref": "0/revision"}`,
//! resolved against that run's actual result.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use glasspdf_core::PdfHooks;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::PdfToolError;

/// The committed cassettes, by name; each is `cassettes/<name>.json` in
/// this crate.
pub const CASSETTE_NAMES: [&str; 6] = [
    "fill-form",
    "flat-overlay",
    "annotate-verify-save",
    "stale-refusal",
    "redact-incomplete",
    "refusals",
];

const CASSETTE_SOURCES: [&str; 6] = [
    include_str!("../cassettes/fill-form.json"),
    include_str!("../cassettes/flat-overlay.json"),
    include_str!("../cassettes/annotate-verify-save.json"),
    include_str!("../cassettes/stale-refusal.json"),
    include_str!("../cassettes/redact-incomplete.json"),
    include_str!("../cassettes/refusals.json"),
];

/// The prefix of the name a cassette gives each written revision.
pub const WRITTEN_REVISION: &str = "written-revision-";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cassette {
    pub name: String,
    pub description: String,
    /// The server's handle namespace; every `pdf_id` derives from it.
    pub session_id: String,
    pub host: CassetteHost,
    pub steps: Vec<CassetteStep>,
}

/// What the host under test serves and stamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CassetteHost {
    /// Source reference to a corpus path under `glasspdf-core`'s
    /// `fixtures/pdf/`.
    pub sources: BTreeMap<String, String>,
    /// What [`PdfHooks::now`] returns, in seconds since the Unix epoch.
    pub clock_unix_seconds: u64,
    /// [`PdfHooks::new_annotation_id`] returns this followed by 1, 2, and
    /// so on.
    pub annotation_id_prefix: String,
}

/// One call: the request as scripted and the result, normalized, in the
/// shape a trace records (`{"error": {"code", "message"}}` for a failure).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CassetteStep {
    pub tool: String,
    pub request: Value,
    pub result: Value,
}

/// Every committed cassette, parsed.
pub fn cassettes() -> Result<Vec<Cassette>, String> {
    CASSETTE_NAMES
        .iter()
        .zip(CASSETTE_SOURCES)
        .map(|(name, source)| {
            let cassette: Cassette = serde_json::from_str(source)
                .map_err(|error| format!("cassette {name} does not parse: {error}"))?;
            if cassette.name != *name {
                return Err(format!(
                    "cassettes/{name}.json names itself {:?}",
                    cassette.name
                ));
            }
            Ok(cassette)
        })
        .collect()
}

/// The fixed clock and numbered annotation ids a cassette's host stamps.
#[derive(Debug)]
pub struct CassetteHooks {
    now: SystemTime,
    prefix: String,
    issued: AtomicU64,
}

impl CassetteHooks {
    pub fn new(host: &CassetteHost) -> Self {
        Self {
            now: UNIX_EPOCH + Duration::from_secs(host.clock_unix_seconds),
            prefix: host.annotation_id_prefix.clone(),
            issued: AtomicU64::new(0),
        }
    }
}

impl PdfHooks for CassetteHooks {
    fn now(&self) -> SystemTime {
        self.now
    }

    fn new_annotation_id(&self) -> String {
        let number = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}{number}", self.prefix)
    }
}

/// A call's outcome in the shape a trace and a cassette record.
pub fn outcome(response: &Result<Value, PdfToolError>) -> Value {
    crate::traced_result(response)
}

/// Run `cassette`'s requests in order through `call`, which returns each
/// call's [`outcome`], and return the steps this run produced: the
/// requests as scripted and the results normalized. Refuses a `$ref` that
/// names a later step or a pointer the earlier result lacks.
pub fn run_cassette(
    cassette: &Cassette,
    mut call: impl FnMut(&str, Value) -> Value,
) -> Result<Vec<CassetteStep>, String> {
    let mut actual: Vec<Value> = Vec::with_capacity(cassette.steps.len());
    let mut normalizer = Normalizer::default();
    let mut steps = Vec::with_capacity(cassette.steps.len());
    for (index, step) in cassette.steps.iter().enumerate() {
        let request = resolve(&step.request, &actual)
            .map_err(|problem| format!("{} step {index}: {problem}", cassette.name))?;
        let result = call(&step.tool, request);
        let normalized = normalizer.normalize(&step.tool, &result);
        actual.push(result);
        steps.push(CassetteStep {
            tool: step.tool.clone(),
            request: step.request.clone(),
            result: normalized,
        });
    }
    Ok(steps)
}

/// Where `actual` differs from `expected`, one line per differing value,
/// naming the step, its tool and the JSON pointer; empty when they agree.
pub fn cassette_diff(expected: &[CassetteStep], actual: &[CassetteStep]) -> Vec<String> {
    let mut lines = Vec::new();
    if expected.len() != actual.len() {
        lines.push(format!(
            "{} steps expected, {} run",
            expected.len(),
            actual.len()
        ));
    }
    for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
        let label = format!("step {index} ({})", expected.tool);
        if expected.tool != actual.tool {
            lines.push(format!(
                "{label}: tool {:?} expected, {:?} run",
                expected.tool, actual.tool
            ));
        }
        diff_values(
            &format!("{label} request"),
            "",
            &expected.request,
            &actual.request,
            &mut lines,
            false,
            false,
        );
        diff_values(
            &label,
            "",
            &expected.result,
            &actual.result,
            &mut lines,
            true,
            false,
        );
    }
    lines
}

fn diff_values(
    label: &str,
    pointer: &str,
    expected: &Value,
    actual: &Value,
    lines: &mut Vec<String>,
    allow_font_geometry: bool,
    font_geometry: bool,
) {
    match (expected, actual) {
        (Value::Object(left), Value::Object(right)) => {
            let keys: std::collections::BTreeSet<&String> =
                left.keys().chain(right.keys()).collect();
            for key in keys {
                let path = format!("{pointer}/{}", key.replace('~', "~0").replace('/', "~1"));
                match (left.get(key), right.get(key)) {
                    (Some(a), Some(b)) => {
                        let derived_geometry = allow_font_geometry
                            && (key == "bboxes"
                                || (left.get("kind").and_then(Value::as_str) == Some("highlight")
                                    && matches!(key.as_str(), "rect" | "quads")));
                        diff_values(
                            label,
                            &path,
                            a,
                            b,
                            lines,
                            allow_font_geometry,
                            derived_geometry,
                        );
                    }
                    (Some(left), None) => {
                        lines.push(format!("{label} {path}: expected {left}, absent"))
                    }
                    (None, Some(right)) => {
                        lines.push(format!("{label} {path}: unexpected {right}"))
                    }
                    (None, None) => {}
                }
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                diff_values(
                    label,
                    &format!("{pointer}/{index}"),
                    left,
                    right,
                    lines,
                    allow_font_geometry,
                    font_geometry,
                );
            }
        }
        (Value::Number(left), Value::Number(right))
            if font_geometry
                && left
                    .as_f64()
                    .zip(right.as_f64())
                    .is_some_and(|(a, b)| (a - b).abs() <= 0.5) => {}
        _ if expected != actual => lines.push(format!(
            "{label} {}: expected {expected}, got {actual}",
            if pointer.is_empty() { "/" } else { pointer }
        )),
        _ => {}
    }
}

/// `{"$ref": "<step>/<pointer>"}` replaced, at any depth, by that earlier
/// result's value.
fn resolve(request: &Value, earlier: &[Value]) -> Result<Value, String> {
    match request {
        Value::Object(map) if map.len() == 1 && map.contains_key("$ref") => {
            let reference = map["$ref"].as_str().ok_or("a $ref must be a string")?;
            let (step, pointer) = reference.split_once('/').unwrap_or((reference, ""));
            let step: usize = step
                .parse()
                .map_err(|_| format!("$ref {reference:?} does not start with a step number"))?;
            let result = earlier
                .get(step)
                .ok_or_else(|| format!("$ref {reference:?} names a step that has not run"))?;
            let pointer = if pointer.is_empty() {
                String::new()
            } else {
                format!("/{pointer}")
            };
            result
                .pointer(&pointer)
                .cloned()
                .ok_or_else(|| format!("$ref {reference:?}: step {step}'s result has no {pointer}"))
        }
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| Ok((key.clone(), resolve(value, earlier)?)))
            .collect::<Result<serde_json::Map<_, _>, String>>()
            .map(Value::Object),
        Value::Array(values) => values
            .iter()
            .map(|value| resolve(value, earlier))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        other => Ok(other.clone()),
    }
}

/// Names each written revision `written-revision-N`, whole revision
/// objects and bare content hashes alike; the revisions `open_pdf`
/// returned (the sources as opened) stay literal.
#[derive(Default)]
struct Normalizer {
    sources: Vec<String>,
    written: BTreeMap<String, usize>,
}

impl Normalizer {
    fn normalize(&mut self, tool: &str, result: &Value) -> Value {
        if tool == "open_pdf" {
            if let Some(hash) = result
                .pointer("/revision/content_hash")
                .and_then(Value::as_str)
            {
                self.sources.push(hash.to_string());
            }
        }
        self.walk(result)
    }

    fn walk(&mut self, value: &Value) -> Value {
        match value {
            Value::Object(map) if Self::is_revision(map) => {
                match self.name(map["content_hash"].as_str().unwrap_or_default()) {
                    Some(symbol) => json!(symbol),
                    None => value.clone(),
                }
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Value::String(hash) if key == "content_hash" => self
                                .name(hash)
                                .map_or_else(|| json!(hash), |symbol| json!(symbol)),
                            other => self.walk(other),
                        };
                        (key.clone(), value)
                    })
                    .collect(),
            ),
            Value::Array(values) => {
                Value::Array(values.iter().map(|value| self.walk(value)).collect())
            }
            other => other.clone(),
        }
    }

    /// A `PdfRevision`: exactly a byte size and a content hash.
    fn is_revision(map: &serde_json::Map<String, Value>) -> bool {
        map.len() == 2
            && map.get("byte_size").is_some_and(Value::is_u64)
            && map.get("content_hash").is_some_and(Value::is_string)
    }

    /// The symbol of a written revision's hash; `None` for a source's.
    fn name(&mut self, hash: &str) -> Option<String> {
        if self.sources.iter().any(|source| source == hash) {
            return None;
        }
        let next = self.written.len() + 1;
        let number = *self.written.entry(hash.to_string()).or_insert(next);
        Some(format!("{WRITTEN_REVISION}{number}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(tool: &str, request: Value, result: Value) -> CassetteStep {
        CassetteStep {
            tool: tool.into(),
            request,
            result,
        }
    }

    fn hash(byte: char) -> String {
        std::iter::repeat_n(byte, 64).collect()
    }

    /// Written hashes are named by first appearance, anywhere a
    /// `content_hash` key holds one; the opened source's stays literal.
    #[test]
    fn written_hashes_are_named_in_order_and_source_hashes_kept() {
        let source = hash('a');
        let cassette = Cassette {
            name: "unit".into(),
            description: String::new(),
            session_id: "unit".into(),
            host: CassetteHost {
                sources: BTreeMap::new(),
                clock_unix_seconds: 0,
                annotation_id_prefix: "id-".into(),
            },
            steps: vec![
                step("open_pdf", json!({}), Value::Null),
                step(
                    "apply_pdf_edits",
                    json!({"base": {"$ref": "0/revision"}}),
                    Value::Null,
                ),
                step(
                    "save_pdf",
                    json!({"revision": {"$ref": "1/revision"}}),
                    Value::Null,
                ),
            ],
        };
        let revision =
            |hash: &str, byte_size: u64| json!({"byte_size": byte_size, "content_hash": hash});
        let results = [
            json!({"revision": revision(&source, 10)}),
            json!({"revision": revision(&hash('b'), 20), "receipt": {"base": revision(&source, 10), "steps": [{"output": revision(&hash('b'), 20)}]}}),
            json!({"revision": revision(&hash('b'), 20), "content_hash": hash('b'), "output": {"revision": revision(&hash('c'), 30)}, "other": {"byte_size": 5, "content_hash": hash('d'), "more": 1}}),
        ];
        let mut requests = Vec::new();
        let steps = run_cassette(&cassette, |_, request| {
            requests.push(request);
            results[requests.len() - 1].clone()
        })
        .unwrap();
        // The requests carried the actual, unnormalized values.
        assert_eq!(requests[1], json!({"base": revision(&source, 10)}));
        assert_eq!(requests[2], json!({"revision": revision(&hash('b'), 20)}));
        assert_eq!(steps[0].result, results[0]);
        assert_eq!(
            steps[1].result,
            json!({"revision": "written-revision-1", "receipt": {"base": revision(&source, 10), "steps": [{"output": "written-revision-1"}]}})
        );
        // A bare hash takes its revision's name; an object with more keys
        // than a revision keeps them, its hash named. Names follow the
        // serialized order, keys sorted: `other` before `output`.
        assert_eq!(
            steps[2].result,
            json!({"revision": "written-revision-1", "content_hash": "written-revision-1", "other": {"byte_size": 5, "content_hash": "written-revision-2", "more": 1}, "output": {"revision": "written-revision-3"}})
        );
        assert_eq!(steps[2].request, cassette.steps[2].request);
    }

    #[test]
    fn a_ref_to_a_later_step_or_a_missing_pointer_is_refused() {
        let later = resolve(&json!({"$ref": "1/revision"}), &[json!({})]).unwrap_err();
        assert!(later.contains("has not run"), "{later}");
        let missing = resolve(&json!({"$ref": "0/revision"}), &[json!({})]).unwrap_err();
        assert!(missing.contains("has no /revision"), "{missing}");
        let whole = resolve(&json!([{"$ref": "0"}]), &[json!({"a": 1})]).unwrap();
        assert_eq!(whole, json!([{"a": 1}]));
    }

    /// A golden edit fails with a line naming the step, tool, pointer and
    /// both values.
    #[test]
    fn a_diff_names_the_step_tool_pointer_and_both_values() {
        let expected = vec![step(
            "verify_pdf_edits",
            json!({}),
            json!({"status": "verified", "warnings": ["a"], "a/b": 1}),
        )];
        let mut actual = expected.clone();
        actual[0].result["status"] = json!("incomplete");
        actual[0].result["a/b"] = json!(2);
        actual[0].result["warnings"] = json!(["a", "b"]);
        let lines = cassette_diff(&expected, &actual);
        assert_eq!(
            lines,
            [
                "step 0 (verify_pdf_edits) /a~1b: expected 1, got 2",
                "step 0 (verify_pdf_edits) /status: expected \"verified\", got \"incomplete\"",
                "step 0 (verify_pdf_edits) /warnings: expected [\"a\"], got [\"a\",\"b\"]",
            ]
        );
        assert!(cassette_diff(&expected, &expected).is_empty());
        assert_eq!(cassette_diff(&expected, &[])[0], "1 steps expected, 0 run");
    }

    #[test]
    fn font_geometry_tolerance_is_bounded_and_never_applies_to_requests_or_other_values() {
        let expected = vec![step(
            "inspect_pdf",
            json!({"rect": [10.0]}),
            json!({
                "items": [{"kind": "highlight", "rect": [10.0], "quads": [[10.0]], "opacity": 1.0},
                          {"kind": "sticky_note", "rect": [10.0]}],
                "bboxes": [[10.0]], "text": "label"
            }),
        )];
        let mut actual = expected.clone();
        actual[0].result["items"][0]["rect"][0] = json!(10.5);
        actual[0].result["items"][0]["quads"][0][0] = json!(9.5);
        actual[0].result["bboxes"][0][0] = json!(10.372);
        assert!(cassette_diff(&expected, &actual).is_empty());
        for pointer in ["/items/0/rect/0", "/items/0/quads/0/0", "/bboxes/0/0"] {
            let mut changed = expected.clone();
            *changed[0].result.pointer_mut(pointer).unwrap() = json!(10.501);
            assert_eq!(cassette_diff(&expected, &changed).len(), 1);
        }
        for pointer in ["/items/0/opacity", "/items/1/rect/0"] {
            let mut changed = expected.clone();
            *changed[0].result.pointer_mut(pointer).unwrap() = json!(10.1);
            assert_eq!(cassette_diff(&expected, &changed).len(), 1);
        }
        actual[0].request["rect"][0] = json!(10.1);
        assert_eq!(cassette_diff(&expected, &actual).len(), 1);
        actual[0].result["text"] = json!("different");
        assert_eq!(cassette_diff(&expected, &actual).len(), 2);
    }

    #[test]
    fn the_hooks_stamp_the_cassettes_clock_and_numbered_ids() {
        let hooks = CassetteHooks::new(&CassetteHost {
            sources: BTreeMap::new(),
            clock_unix_seconds: 1_790_000_000,
            annotation_id_prefix: "cassette-".into(),
        });
        assert_eq!(hooks.now(), UNIX_EPOCH + Duration::from_secs(1_790_000_000));
        assert_eq!(hooks.new_annotation_id(), "cassette-1");
        assert_eq!(hooks.new_annotation_id(), "cassette-2");
    }
}
