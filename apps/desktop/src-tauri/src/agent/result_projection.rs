//! Bounded model-facing projections of oversized tool results.
//!
//! The bounded-results contract: a tool execution produces THREE artifacts,
//! not one string — the full host result (evidence capture, security
//! bookkeeping, UI events, hooks all consume it unchanged), a bounded structured projection that is what the
//! MODEL sees in history, and a durable handle to the full result. This
//! module builds the projection.
//!
//! It is deliberately NOT a string truncator. Chopping serialized JSON at a
//! byte offset produces invalid JSON and silently destroys the fields the
//! model must never lose (`complete`, `truncated`, error text, counts). The
//! projector parses the payload and reduces it structurally: small fields
//! survive whole, the big arrays lose tail items with an explicit
//! `<key>OmittedForContext` count, big strings clip with an explicit count,
//! and the envelope names the handle that stores the full result.
//!
//! The budget applies at the history-insertion site, AFTER the loop's
//! internal bookkeeping consumed the full payload — see
//! `SimpleLoop::bound_tool_result_for_history`.

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::tools::{Tool, ToolResult};
use super::types::ToolCategory;

/// A tool result whose compact serialization exceeds this many bytes is
/// projected; smaller results enter history byte-identical to today.
pub const MODEL_RESULT_BUDGET_BYTES: usize = 32 * 1024;
/// Compact-serialized budget for the projection's `preview` value.
const PREVIEW_BUDGET_BYTES: usize = 24 * 1024;
/// A field this small is kept whole (flags, counts, ids, column lists)…
const SMALL_FIELD_KEEP_BYTES: usize = 2 * 1024;
/// …but small fields collectively stop at this, so ten thousand 2KB fields
/// cannot smuggle megabytes past the projector.
const SMALL_FIELDS_TOTAL_BYTES: usize = 8 * 1024;
/// Clip cap for one oversized string field inside the preview.
const STRING_CLIP_BYTES: usize = 4 * 1024;
/// Head kept from an oversized PLAIN-TEXT result…
const TEXT_HEAD_BUDGET_BYTES: usize = 8 * 1024;
/// …and tail. Build and test output puts the verdict — the failure
/// summary, the exit line, the counts — at the END, so a head-only clip
/// throws away the one part the model needs. The two together are the
/// preview budget; both are measured in ESCAPED bytes like every other
/// clip in this module.
const TEXT_TAIL_BUDGET_BYTES: usize = 16 * 1024;
/// Large fields that must reach the model before optional detail: an
/// overview's sheet inventory and an inspect report's verdicts. serde_json
/// is built without preserve_order, so everything else goes alphabetically,
/// and `cells` would otherwise spend the budget before `problems`.
const LEADING_LARGE_KEYS: &[&str] = &["sheets", "problems"];

/// The completion, truncation, error, identity and paging fields the model
/// cannot reason without. ONE list serves both places that shrink a result,
/// so they cannot drift: the projector (`reduce_object`) keeps each whole
/// past the small-fields running cap (the 2KB per-field guard still
/// applies), and an old result's stub (`retention_reference`) keeps each
/// value up to 512 bytes.
const PROTECTED_KEYS: &[&str] = &[
    "success",
    "error",
    "complete",
    "recovery_available",
    "completion_state",
    "truncated",
    "truncatedForContext",
    "truncatedRuleIds",
    "checkedRules",
    "sourceUrl",
    "sourceHash",
    "tableCount",
    "totalMatched",
    "total_matched",
    "rowCount",
    "row_count",
    "findingCount",
    "snapshotId",
    "ledgerSeq",
    "resultHandle",
    "handleId",
    "stale",
    "currentLedgerSeq",
    "currentSnapshotId",
    "modelId",
    "model_id",
    "resourceId",
    "cursor",
    "offsetBytes",
    "returnedBytes",
    "hasMore",
    "message",
];

pub fn needs_projection(payload: &str) -> bool {
    payload.len() > MODEL_RESULT_BUDGET_BYTES
}

/// Bind to the state that produced the result, never a later DB read.
/// Typed deserialization skips unknown fields without allocating their
/// rows, accepts pretty JSON, and ignores loop-appended decorations.
/// Missing/malformed identities stay unbound instead of guessing a version.
pub fn extract_result_binding(
    payload: &str,
) -> Option<crate::storage::tool_result_handles::HandleBinding> {
    let binding = serde_json::Deserializer::from_str(payload)
        .into_iter::<crate::storage::tool_result_handles::HandleBinding>()
        .next()?
        .ok()?;
    (!binding.model_id.trim().is_empty()
        && binding.model_id.len() < 200
        && binding.ledger_seq >= 0
        && binding
            .snapshot_id
            .as_ref()
            .is_none_or(|id| !id.trim().is_empty() && id.len() < 200))
    .then_some(binding)
}

/// Loop-appended decorations (citation blocks, reminders, one skill body,
/// nudges) stay far under this. Anything larger is tool output that merely
/// began with a JSON value and must be bounded as text, not re-appended
/// whole.
const MAX_DECORATION_BYTES: usize = 8 * 1024;

/// Split a tool payload into its leading JSON object or array and the
/// trailing text the loop appended after it (citation blocks, reminders,
/// injected skills). Returns the whole payload as body with empty trailing
/// when it does not lead with an object or array, or when the trailing text
/// is larger than any decoration: output that only starts with a JSON value
/// (`seq`, `grep -n`, `wc -l`, JSONL) is text.
pub fn split_trailing_decorations(payload: &str) -> (&str, &str) {
    if !payload.trim_start().starts_with(['{', '[']) {
        return (payload, "");
    }
    let mut stream =
        serde_json::Deserializer::from_str(payload).into_iter::<serde::de::IgnoredAny>();
    if let Some(Ok(_)) = stream.next() {
        let end = stream.byte_offset();
        let trailing = payload[end..].trim_start_matches('\n');
        if trailing.len() <= MAX_DECORATION_BYTES {
            return (&payload[..end], trailing);
        }
    }
    (payload, "")
}

/// Preserve retrieval/version and completion semantics when an OLD result
/// becomes a small context stub. A pretty envelope's first line is just
/// `{`, and compact envelopes can bury their handle after a large preview.
pub fn retention_reference(payload: &str) -> String {
    let Some(Ok(Value::Object(map))) = serde_json::Deserializer::from_str(payload)
        .into_iter::<Value>()
        .next()
    else {
        return String::new();
    };
    let mut reference = Map::new();
    // A projection carries semantic fields in preview and retrieval at the
    // outer level. Outer fields win, especially truncatedForContext.
    for source in map
        .get("preview")
        .and_then(Value::as_object)
        .into_iter()
        .chain([&map])
    {
        // HTML table windows keep their exact recovery coordinates without
        // retaining the potentially large cells array or caption.
        if let Some(table) = source.get("table").and_then(Value::as_object) {
            let position: Map<String, Value> = [
                "tableIndex",
                "rowOffset",
                "columnOffset",
                "returnedRows",
                "returnedColumns",
            ]
            .into_iter()
            .filter_map(|key| {
                table
                    .get(key)
                    .filter(|value| value.is_u64())
                    .map(|value| (key.into(), value.clone()))
            })
            .collect();
            if !position.is_empty() {
                reference.insert("table".into(), Value::Object(position));
            }
        }
        for &key in PROTECTED_KEYS {
            if let Some(value) = source.get(key) {
                if compact_len(value) <= 512 {
                    reference.insert(key.into(), value.clone());
                    if key == "error" {
                        reference.remove("errorTruncatedForContext");
                    }
                } else if key == "error" {
                    let detail = value.as_str().map_or_else(
                        || "Error details omitted; retrieve the original result".to_string(),
                        |text| {
                            let (end, _) = clip_by_escaped_len(text, 400);
                            text[..end].to_string()
                        },
                    );
                    reference.insert(key.into(), Value::String(detail));
                    reference.insert("errorTruncatedForContext".into(), Value::Bool(true));
                }
            }
        }
    }
    if reference.is_empty() {
        String::new()
    } else {
        Value::Object(reference).to_string()
    }
}

/// The longest prefix of `text` whose JSON-STRING-escaped serialization
/// fits `escaped_budget` bytes, as (byte end-offset, escaped bytes used).
/// Clipping by raw bytes while paying escaped bytes let escape-dense
/// payloads (ANSI codes, quotes) overshoot the projection budget ~4x —
/// review finding 20.
fn clip_by_escaped_len(text: &str, escaped_budget: usize) -> (usize, usize) {
    let mut used = 0usize;
    let mut end = 0usize;
    for (index, c) in text.char_indices() {
        let cost = escaped_char_cost(c);
        if used + cost > escaped_budget {
            break;
        }
        used += cost;
        end = index + c.len_utf8();
    }
    (end, used)
}

/// Mirror of [`clip_by_escaped_len`] from the other end: the longest
/// SUFFIX of `text` that fits `escaped_budget`, as (byte start-offset,
/// escaped bytes used). Walking backwards keeps the split on a character
/// boundary for the same reason the forward walk does.
fn clip_tail_by_escaped_len(text: &str, escaped_budget: usize) -> (usize, usize) {
    let mut used = 0usize;
    let mut start = text.len();
    for (index, c) in text.char_indices().rev() {
        let cost = escaped_char_cost(c);
        if used + cost > escaped_budget {
            break;
        }
        used += cost;
        start = index;
    }
    (start, used)
}

/// Bytes one character costs once serialized inside a JSON string.
fn escaped_char_cost(c: char) -> usize {
    match c {
        '"' | '\\' => 2,
        '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6, // \uXXXX
        c => c.len_utf8(),
    }
}

/// Build the bounded projection of `payload`. `handle_id` names the stored
/// full result when the mint succeeded; without it the projection still
/// bounds the transcript and says how to re-fetch (narrower re-query).
pub fn project(payload: &str, handle_id: Option<&str>) -> String {
    // Which reduction ran decides the retrieval advice below. A structured
    // payload came from a query the model can re-issue narrower; plain text
    // came from a shell run or an error string, where "WHERE/LIMIT" is
    // nonsense vocabulary and paging the omitted range is the real answer.
    let mut preview_is_plain_text = false;
    let preview = match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(map)) => Value::Object(reduce_object(&map)),
        Ok(Value::Array(items)) => {
            let mut out = Map::new();
            let (kept, omitted) = reduce_array(&items, PREVIEW_BUDGET_BYTES);
            out.insert("items".to_string(), Value::Array(kept));
            if omitted > 0 {
                out.insert("itemsOmittedForContext".to_string(), Value::from(omitted));
            }
            Value::Object(out)
        }
        Ok(Value::String(text)) => {
            preview_is_plain_text = true;
            clipped_text_value(&text)
        }
        // Numbers/bools this big cannot exist; treat anything else as text.
        _ => {
            preview_is_plain_text = true;
            clipped_text_value(payload)
        }
    };

    let retrieval = match (preview_is_plain_text, handle_id) {
        (true, Some(id)) => format!(
            "Full output stored under result handle \"{id}\" (valid for this run \
             only). The preview keeps the head and tail; read the omitted middle \
             with the result_slice tool — handleId \"{id}\", offsetBytes stepping \
             through the range named by textExtentBytes."
        ),
        (true, None) => "Full output was too large for the conversation and is not stored. \
                         The preview keeps the head and tail; if you need the omitted \
                         middle, re-run the command producing less output (filter or \
                         grep it, or scope it to fewer targets)."
            .to_string(),
        (false, Some(id)) => format!(
            "Full result stored under result handle \"{id}\" (valid for this run \
             only) — page it with the result_slice tool, or better, re-run the \
             query narrower (WHERE/LIMIT/maxRows/maxFindings)."
        ),
        (false, None) => "Full result was too large for the conversation and is not stored — \
                          re-run the query narrower (WHERE/LIMIT/maxRows/maxFindings)."
            .to_string(),
    };

    let mut envelope = Map::new();
    envelope.insert("truncatedForContext".to_string(), Value::Bool(true));
    envelope.insert("originalBytes".to_string(), Value::from(payload.len()));
    if let Some(id) = handle_id {
        envelope.insert("resultHandle".to_string(), Value::from(id));
    }
    envelope.insert("retrieval".to_string(), Value::from(retrieval));
    envelope.insert("preview".to_string(), preview);

    // Compact on purpose: projections never pay the pretty-print tax.
    serde_json::to_string(&Value::Object(envelope))
        .unwrap_or_else(|_| "{\"truncatedForContext\":true}".to_string())
}

/// Serialized overhead one object entry costs beyond its value: quotes and
/// colon around the key, comma, and slack for the omitted-count sibling.
fn entry_overhead(key: &str) -> usize {
    key.len() + 16
}

fn reduce_object(map: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let mut small_used = 0usize;
    let mut large: Vec<(&String, &Value, usize)> = Vec::new();

    for (key, value) in map {
        let size = compact_len(value) + entry_overhead(key);
        let protected = PROTECTED_KEYS.contains(&key.as_str());
        // Protected semantic fields bypass the running small-fields cap —
        // alphabetical pressure from thousands of tiny keys must never
        // push `truncated`/`complete`/`error` into the omitted bucket.
        if size <= SMALL_FIELD_KEEP_BYTES
            && (protected || small_used + size <= SMALL_FIELDS_TOTAL_BYTES)
        {
            if !protected {
                small_used += size;
            }
            out.insert(key.clone(), value.clone());
        } else {
            large.push((key, value, size));
        }
    }

    // Alphabetical reduction used to spend the budget on namedRanges and
    // omit sheets, and on cells and omit problems.
    large.sort_by_key(|(key, _, _)| {
        LEADING_LARGE_KEYS
            .iter()
            .position(|leading| *leading == key.as_str())
            .unwrap_or(LEADING_LARGE_KEYS.len())
    });
    let mut remaining = PREVIEW_BUDGET_BYTES;
    let mut fields_skipped = 0usize;
    for (key, value, size) in large {
        // Budget exhausted: count the rest instead of leaking key-overhead
        // bytes one entry at a time.
        if remaining <= entry_overhead(key) {
            fields_skipped += 1;
            continue;
        }
        remaining -= entry_overhead(key);
        match value {
            Value::Array(items) => {
                let (kept, omitted) = reduce_array(items, remaining);
                remaining = remaining.saturating_sub(compact_len(&Value::Array(kept.clone())));
                let kept_none = kept.is_empty() && !items.is_empty();
                out.insert(key.clone(), Value::Array(kept));
                if omitted > 0 {
                    // The sibling entry repeats the key: charge it too, or
                    // multi-KB keys pay half fare (review finding 15).
                    remaining = remaining.saturating_sub(key.len() + 32);
                    out.insert(format!("{key}OmittedForContext"), Value::from(omitted));
                }
                if kept_none {
                    // A first record too big for the whole budget still
                    // deserves a bounded glimpse (C2 acceptance): clamp it
                    // as an escaped string next to the empty array.
                    let first = serde_json::to_string(&items[0]).unwrap_or_default();
                    let (end, escaped_used) = clip_by_escaped_len(&first, SMALL_FIELD_KEEP_BYTES);
                    remaining = remaining.saturating_sub(escaped_used + key.len() + 40);
                    out.insert(
                        format!("{key}FirstRecordPreview"),
                        Value::from(format!("{}…", &first[..end])),
                    );
                }
            }
            Value::String(text) => {
                // Budget the ESCAPED size — what the serialized projection
                // actually pays — not the raw bytes (review finding 20).
                let clip = remaining.min(STRING_CLIP_BYTES);
                let (end, escaped_used) = clip_by_escaped_len(text, clip);
                let omitted_chars = text[end..].chars().count();
                remaining = remaining.saturating_sub(escaped_used);
                out.insert(key.clone(), Value::from(&text[..end]));
                if omitted_chars > 0 {
                    remaining = remaining.saturating_sub(key.len() + 32);
                    out.insert(
                        format!("{key}CharsOmittedForContext"),
                        Value::from(omitted_chars),
                    );
                }
            }
            other => {
                if size <= remaining {
                    remaining -= size;
                    out.insert(key.clone(), other.clone());
                } else {
                    let mut marker = Map::new();
                    marker.insert("omittedForContext".to_string(), Value::Bool(true));
                    marker.insert("bytes".to_string(), Value::from(size));
                    remaining = remaining.saturating_sub(48);
                    out.insert(key.clone(), Value::Object(marker));
                }
            }
        }
    }
    if fields_skipped > 0 {
        out.insert(
            "fieldsOmittedForContext".to_string(),
            Value::from(fields_skipped),
        );
    }
    out
}

/// Head items of `items` whose cumulative compact size — separators and
/// brackets included, or single-digit-item arrays overshoot 2x (review
/// finding 22) — fits `budget`, plus how many were dropped. An oversized
/// FIRST item is not kept whole — that would recreate the single-record
/// bypass this module exists to close — the caller adds a bounded preview.
fn reduce_array(items: &[Value], budget: usize) -> (Vec<Value>, usize) {
    let mut kept = Vec::new();
    let mut used = 2usize; // brackets
    for item in items {
        let size = compact_len(item) + 1; // comma separator
        if used + size > budget {
            break;
        }
        used += size;
        kept.push(item.clone());
    }
    let omitted = items.len() - kept.len();
    (kept, omitted)
}

/// Bound a plain-text result to the preview budget while keeping BOTH
/// ends. A head-only clip was silently the wrong shape for the payloads
/// that oversize most often — compiler output, test runs, long logs —
/// because those put the verdict last: the model saw the first 24KB of a
/// build and never the line that said which test failed.
///
/// Both cuts land on character boundaries and are measured in escaped
/// bytes, so an escape-dense payload cannot overshoot the budget. The gap
/// between them carries an explicit marker naming the omitted character
/// count, `charsOmittedForContext` keeps that count under the key existing
/// consumers already read, and `textExtentBytes` reports where the head
/// ends and the tail starts so `result_slice` can page the middle.
fn clipped_text_value(text: &str) -> Value {
    let mut out = Map::new();
    let (head_end, head_escaped) = clip_by_escaped_len(text, TEXT_HEAD_BUDGET_BYTES);
    if head_end == text.len() {
        // Fits the head budget whole: byte-identical to the input, no
        // marker, no counts.
        out.insert("text".to_string(), Value::from(text));
        return Value::Object(out);
    }

    // Whatever the head did not spend is still the tail's to use, capped at
    // the tail budget so the two together never exceed the preview budget.
    let tail_budget = PREVIEW_BUDGET_BYTES
        .saturating_sub(head_escaped)
        .min(TEXT_TAIL_BUDGET_BYTES);
    let remainder = &text[head_end..];
    let (tail_offset, _) = clip_tail_by_escaped_len(remainder, tail_budget);
    let tail_start = head_end + tail_offset;
    let omitted = text[head_end..tail_start].chars().count();

    if omitted == 0 {
        // Head and tail met in the middle — nothing was dropped, so do not
        // fabricate a truncation marker.
        out.insert("text".to_string(), Value::from(text));
        return Value::Object(out);
    }

    out.insert(
        "text".to_string(),
        Value::from(format!(
            "{}\n…[{omitted} characters omitted from the middle of this output; the head \
             and tail are shown]…\n{}",
            &text[..head_end],
            &text[tail_start..]
        )),
    );
    out.insert("charsOmittedForContext".to_string(), Value::from(omitted));
    out.insert(
        "textExtentBytes".to_string(),
        json!({
            "headEndsAtByte": head_end,
            "tailStartsAtByte": tail_start,
            "totalBytes": text.len(),
        }),
    );
    Value::Object(out)
}

fn compact_len(value: &Value) -> usize {
    serde_json::to_string(value).map_or(0, |s| s.len())
}

/// Retrieval half of the bounded-results split: pages a stored full result
/// by its handle. Run-scoped — the tool is constructed with the run's id
/// and the store answers "unknown handle" for any other run's ids.
pub struct ResultSliceTool {
    run_id: String,
}

impl ResultSliceTool {
    pub fn new(run_id: String) -> Self {
        Self { run_id }
    }
}

#[async_trait]
impl Tool for ResultSliceTool {
    fn name(&self) -> &str {
        "result_slice"
    }

    fn description(&self) -> &str {
        "Page a stored oversized tool result by its resultHandle (from a \
         truncatedForContext envelope). Returns a raw byte slice of the ORIGINAL \
         full result plus offsets/totals for continuing. Prefer re-running the \
         source query narrower (WHERE/LIMIT/maxRows/maxFindings); slice only when \
         you genuinely need more of a result you already saw the head of."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "handleId": { "type": "string", "description": "The resultHandle named by a truncated tool result." },
                "offsetBytes": { "type": "integer", "default": 0, "description": "Byte offset to continue from (use the previous slice's offsetBytes + returnedBytes)." },
                "maxBytes": { "type": "integer", "default": 16384, "description": "Bytes per page, capped at 32768." }
            },
            "required": ["handleId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads a stored tool-result payload owned by this run; no writes."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let Some(handle_id) = input
            .get("handleId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return ToolResult::error("Missing 'handleId' parameter");
        };
        let offset = input
            .get("offsetBytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let max_bytes = input
            .get("maxBytes")
            .and_then(Value::as_u64)
            .unwrap_or(16_384) as usize;
        match crate::storage::tool_result_handles::read_slice(
            handle_id,
            &self.run_id,
            offset,
            max_bytes,
        ) {
            Ok(Some(slice)) => ToolResult::ok(&slice),
            Ok(None) => ToolResult::error(
                "Unknown result handle for this run — handles are run-scoped and \
                 expire with the run. Re-run the source query instead.",
            ),
            Err(error) => ToolResult::error(format!("Could not read result handle: {error}. Re-run the original read with a narrower scope; do not repeat a write to recreate its result.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fat_rows_payload(rows: usize) -> String {
        let rows: Vec<Value> = (0..rows)
            .map(|i| json!([format!("Sheet{}", i % 15), format!("A{i}"), "x".repeat(60)]))
            .collect();
        serde_json::to_string_pretty(&json!({
            "modelId": "sheet_model_test",
            "columns": ["sheet_name", "cell_ref", "display_value"],
            "rowCount": rows.len(),
            "truncated": false,
            "rows": rows,
        }))
        .unwrap()
    }

    #[test]
    fn small_results_do_not_need_projection() {
        assert!(!needs_projection("{\"ok\":true}"));
        assert!(needs_projection(&"x".repeat(MODEL_RESULT_BUDGET_BYTES + 1)));
    }

    #[test]
    fn binding_reads_typed_top_level_identity_in_compact_pretty_and_decorated_json() {
        let value = json!({
            "modelId": "sheet_model_a", "snapshotId": "snap_a", "ledgerSeq": 7,
            "rows": [{"modelId": "wrong", "ledgerSeq": 100}],
        });
        for body in [
            value.to_string(),
            serde_json::to_string_pretty(&value).unwrap(),
            format!(
                "{}\n\nSources: synthetic",
                serde_json::to_string_pretty(&value).unwrap()
            ),
        ] {
            let binding = extract_result_binding(&body).unwrap();
            assert_eq!(binding.model_id, "sheet_model_a");
            assert_eq!(binding.snapshot_id.as_deref(), Some("snap_a"));
            assert_eq!(binding.ledger_seq, 7);
        }
        for body in [
            r#"{"rows":[{"modelId":"nested","ledgerSeq":7}]}"#,
            r#"{"modelId":"missing_revision"}"#,
            r#"{"modelId":"m","ledgerSeq":"7"}"#,
            r#"{"modelId":"m","ledgerSeq":-1}"#,
            r#"{"modelId":" ","ledgerSeq":7}"#,
            "plain text containing modelId",
        ] {
            assert!(extract_result_binding(body).is_none(), "{body}");
        }
    }

    #[test]
    fn workbook_sheet_inventory_survives_thousands_of_named_ranges() {
        let sheets: Vec<Value> = (0..19)
            .map(|i| {
                json!({
                    "name": format!("Sheet{i}"), "index": i, "formulaCells": 100,
                    "occupied": {"firstRow":1,"lastRow":200,"firstColumn":1,"lastColumn":30},
                    "populatedCells":200, "formulaErrors":0,
                })
            })
            .collect();
        let payload = json!({
            "sheets": sheets,
            "namedRanges": (0..4000).map(|i| json!({
                "name":format!("Definition{i}"),"range":"Sheet1!$A$1:$B$200"
            })).collect::<Vec<_>>(),
            "crossSheetDependencies": (0..60).map(|i| json!({
                "from":format!("Sheet{i}"),"dependsOn":"Sheet1","references":10
            })).collect::<Vec<_>>()
        })
        .to_string();
        let projected = project(&payload, Some("trh_map"));
        let result: Value = serde_json::from_str(&projected).unwrap();
        assert_eq!(result["preview"]["sheets"], json!(sheets));
        assert!(
            result["preview"]["namedRangesOmittedForContext"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4096);
    }

    /// An inspect report's verdicts must reach the model before its cell
    /// detail. Alphabetically `cells` spent the whole budget first and the
    /// model saw `problems: []` beside problemsOmittedForContext.
    #[test]
    fn inspect_problems_survive_ahead_of_cell_detail() {
        let problems: Vec<Value> = (1..=100)
            .map(|n| {
                json!({
                    "kind": "overflow", "severity": "error", "at": format!("Bookings!A{n}"),
                    "message": format!("A{n} renders '2026-09-11' (~72px) in a 89px column with no room to spill; Excel would show ####."),
                })
            })
            .collect();
        let cells: Vec<Value> = (1..=500)
            .map(|n| {
                json!({
                    "ref": format!("A{n}"), "text": "2026-09-11", "numFmt": "yyyy-mm-dd",
                    "fit": {"state": "clipped", "textPx": 72.0, "availPx": 17.0},
                })
            })
            .collect();
        let payload = serde_json::to_string_pretty(&json!({
            "ok": false,
            "summary": {"problems": 176, "overflow": 165},
            "problems": problems,
            "cells": cells,
            "truncated": {"cells": true, "problems": true, "charts": false},
        }))
        .unwrap();
        assert!(needs_projection(&payload));
        let result: Value = serde_json::from_str(&project(&payload, Some("trh_inspect"))).unwrap();
        assert_eq!(result["preview"]["problems"], json!(problems));
        assert!(result["preview"].get("problemsOmittedForContext").is_none());
        assert!(
            result["preview"]["cellsOmittedForContext"]
                .as_u64()
                .unwrap()
                > 0
        );
    }

    #[test]
    fn retention_reference_keeps_handle_version_and_error_semantics_without_rows() {
        let projected = project(
            &json!({
                "modelId":"m","snapshotId":"s","ledgerSeq":9,"complete":false,
                "error":"incomplete calculation", "rows":["x".repeat(100_000)]
            })
            .to_string(),
            Some("trh_retrieve"),
        );
        let stub: Value = serde_json::from_str(&retention_reference(&projected)).unwrap();
        assert_eq!(stub["resultHandle"], "trh_retrieve");
        assert_eq!(stub["modelId"], "m");
        assert_eq!(stub["ledgerSeq"], 9);
        assert_eq!(stub["complete"], false);
        assert_eq!(stub["error"], "incomplete calculation");
        assert!(stub.get("rows").is_none());
        assert!(stub.to_string().len() < 512);
    }

    /// One list, two shrink paths: every protected key survives the
    /// projection under small-field pressure and then the old-result stub.
    #[test]
    fn every_protected_key_survives_projection_and_stubbing() {
        let mut payload = Map::new();
        // Padding sorts first and exhausts the small-fields running cap.
        for i in 0..2_000 {
            payload.insert(format!("a{i:04}"), json!("padding"));
        }
        for key in PROTECTED_KEYS {
            payload.insert((*key).to_string(), json!(1));
        }
        payload.insert("rows".into(), json!(vec!["x".repeat(100); 1_000]));
        let projected = project(&Value::Object(payload).to_string(), Some("trh_keys"));
        let preview = serde_json::from_str::<Value>(&projected).unwrap()["preview"].clone();
        let stub: Value = serde_json::from_str(&retention_reference(&projected)).unwrap();
        for key in PROTECTED_KEYS {
            assert!(preview.get(*key).is_some(), "projection dropped {key}");
            assert!(stub.get(*key).is_some(), "stub dropped {key}");
        }
        assert!(stub.get("rows").is_none());
    }

    #[test]
    fn retention_reference_preserves_long_error_presence_with_bounded_detail() {
        for error in [
            json!("failure 😀\n".repeat(1_000)),
            json!({"details":"x".repeat(5_000)}),
        ] {
            let payload =
                serde_json::to_string_pretty(&json!({"preview":{"error":error}})).unwrap();
            let reference = retention_reference(&payload);
            let value: Value = serde_json::from_str(&reference).unwrap();
            assert!(!value["error"].as_str().unwrap().is_empty());
            assert_eq!(value["errorTruncatedForContext"], true);
            assert!(reference.len() < 512);
        }
        let outer_wins = retention_reference(
            &json!({"preview":{"error":"x".repeat(5_000)},"error":"current failure"}).to_string(),
        );
        let value: Value = serde_json::from_str(&outer_wins).unwrap();
        assert_eq!(value["error"], "current failure");
        assert!(value.get("errorTruncatedForContext").is_none());
    }

    #[test]
    fn projection_is_valid_bounded_json_preserving_the_small_fields() {
        let payload = fat_rows_payload(5_000);
        assert!(needs_projection(&payload));
        let projected = project(&payload, Some("trh_test"));

        assert!(
            projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4_096,
            "{}",
            projected.len()
        );
        let value: Value = serde_json::from_str(&projected).expect("projection parses");
        assert_eq!(value["truncatedForContext"], json!(true));
        assert_eq!(value["resultHandle"], json!("trh_test"));
        assert_eq!(value["originalBytes"], json!(payload.len()));
        // Flags and counts survive whole.
        assert_eq!(value["preview"]["modelId"], json!("sheet_model_test"));
        assert_eq!(value["preview"]["rowCount"], json!(5_000));
        assert_eq!(value["preview"]["columns"].as_array().unwrap().len(), 3);
        // Rows kept from the head, the tail counted, the sum consistent.
        let kept = value["preview"]["rows"].as_array().unwrap().len();
        let omitted = value["preview"]["rowsOmittedForContext"].as_u64().unwrap() as usize;
        assert!(kept > 0);
        assert_eq!(kept + omitted, 5_000);
        assert_eq!(value["preview"]["rows"][0][1], json!("A0"));
    }

    /// The single-record bypass stays closed: one aggregated row bigger
    /// than the whole budget is dropped from the preview (counted, stored
    /// under the handle) — but the model still gets a bounded GLIMPSE of
    /// it (C2 acceptance), never the whole record.
    #[test]
    fn an_oversized_single_record_never_passes_whole() {
        let huge_row = json!([{"agg": "y".repeat(200_000)}]);
        let payload = serde_json::to_string(&json!({
            "rowCount": 1,
            "rows": huge_row,
        }))
        .unwrap();
        let projected = project(&payload, Some("trh_agg"));
        assert!(projected.len() < MODEL_RESULT_BUDGET_BYTES);
        let value: Value = serde_json::from_str(&projected).unwrap();
        assert_eq!(value["preview"]["rows"].as_array().unwrap().len(), 0);
        assert_eq!(value["preview"]["rowsOmittedForContext"], json!(1));
        let glimpse = value["preview"]["rowsFirstRecordPreview"].as_str().unwrap();
        assert!(glimpse.starts_with("{\"agg\""));
        assert!(glimpse.len() <= 2_200, "glimpse bounded: {}", glimpse.len());
        assert!(glimpse.ends_with('…'));
    }

    /// Review finding 20: escape-dense payloads (ANSI codes, quotes) used
    /// to clip by RAW bytes but pay ESCAPED bytes — a control-character
    /// text could serialize 4x over the pinned ceiling.
    #[test]
    fn escape_dense_payloads_stay_bounded() {
        let ansi = "\u{1b}[31m".repeat(30_000); // ESC escapes to 6 bytes
        let projected = project(&ansi, None);
        assert!(
            projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4_096,
            "escape-dense text overshot: {}",
            projected.len()
        );
        assert!(serde_json::from_str::<Value>(&projected).is_ok());

        let stringy_field = serde_json::to_string(&json!({
            "log": "\"quoted\"\n".repeat(20_000),
        }))
        .unwrap();
        let projected = project(&stringy_field, None);
        assert!(
            projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4_096,
            "escape-dense field overshot: {}",
            projected.len()
        );
    }

    /// Review finding 22: single-digit array items paid no separator cost,
    /// letting a numeric column dump serialize ~2x over the budget.
    #[test]
    fn tiny_item_arrays_pay_their_separators() {
        let payload = serde_json::to_string(&json!({
            "values": (0..40_000).map(|i| i % 10).collect::<Vec<_>>(),
        }))
        .unwrap();
        let projected = project(&payload, None);
        assert!(
            projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4_096,
            "tiny-item array overshot: {}",
            projected.len()
        );
    }

    /// Protected semantic keys survive alphabetical pressure from
    /// thousands of small fields that would otherwise exhaust the
    /// small-fields cap before the reducer reaches them.
    #[test]
    fn protected_keys_survive_small_field_pressure() {
        let mut map = Map::new();
        for i in 0..8_000 {
            map.insert(format!("a{i:05}"), json!("v"));
        }
        map.insert("truncated".to_string(), json!(true));
        map.insert("totalMatched".to_string(), json!(38_214));
        map.insert("error".to_string(), json!("engine said no"));
        let payload = serde_json::to_string(&Value::Object(map)).unwrap();
        let projected = project(&payload, None);
        let value: Value = serde_json::from_str(&projected).unwrap();
        assert_eq!(value["preview"]["truncated"], json!(true));
        assert_eq!(value["preview"]["totalMatched"], json!(38_214));
        assert_eq!(value["preview"]["error"], json!("engine said no"));
    }

    #[test]
    fn recovery_status_survives_projection_and_history_retention_without_promotion() {
        for available in [false, true] {
            let mut map = Map::new();
            for i in 0..8_000 {
                map.insert(format!("a{i:05}"), json!("padding"));
            }
            map.insert("receipt".into(), json!({"details":"x".repeat(100_000)}));
            map.insert("recovery_available".into(), json!(available));
            map.insert("completion_state".into(), json!("edited_not_saved"));
            let projected = project(&Value::Object(map).to_string(), Some("owned-result"));
            let value: Value = serde_json::from_str(&projected).unwrap();
            assert_eq!(value["preview"]["recovery_available"], available);
            assert_eq!(value["preview"]["completion_state"], "edited_not_saved");
            let stub: Value = serde_json::from_str(&retention_reference(&projected)).unwrap();
            assert_eq!(stub["recovery_available"], available);
            assert_eq!(stub["completion_state"], "edited_not_saved");
        }
        let absent = project(&json!({"receipt":"x".repeat(100_000)}).to_string(), None);
        assert!(serde_json::from_str::<Value>(&absent).unwrap()["preview"]
            .get("recovery_available")
            .is_none());
    }

    /// Review finding 21: loop-appended decorations after the JSON body
    /// must split off cleanly so the structure-aware path still runs.
    #[test]
    fn trailing_decorations_split_from_the_json_body() {
        let (body, trailing) =
            split_trailing_decorations("{\"ok\":true}\n\nSources:\n[1] Sheet1!B2");
        assert_eq!(body, "{\"ok\":true}");
        assert!(trailing.starts_with("Sources:"));

        let (body, trailing) = split_trailing_decorations("{\"ok\":true}");
        assert_eq!(body, "{\"ok\":true}");
        assert!(trailing.is_empty());

        let (body, trailing) = split_trailing_decorations("plain error text, no json");
        assert_eq!(body, "plain error text, no json");
        assert!(trailing.is_empty());
    }

    /// Tool output that merely starts with a JSON value (`seq`, `cat -n`,
    /// `grep -n`, JSONL) is text, not a body plus decorations: it is
    /// bounded whole, never re-appended past the budget.
    #[test]
    fn output_that_only_starts_with_a_json_value_is_bounded_as_text() {
        let seq: String = (1..=20_000).map(|i| format!("{i}\n")).collect();
        let jsonl: String = (1..6_000).map(|i| format!("{{\"i\":{i}}}\n")).collect();
        for payload in [seq.as_str(), jsonl.as_str()] {
            assert_eq!(split_trailing_decorations(payload), (payload, ""));
            let projected = project(payload, Some("trh_x"));
            assert!(
                projected.len() < MODEL_RESULT_BUDGET_BYTES,
                "{} bytes",
                projected.len()
            );
        }
    }

    #[test]
    fn oversized_plain_text_clips_with_an_explicit_count() {
        let text = format!("error header line\n{}", "e".repeat(100_000));
        let projected = project(&text, None);
        assert!(projected.len() < MODEL_RESULT_BUDGET_BYTES);
        let value: Value = serde_json::from_str(&projected).unwrap();
        let preview_text = value["preview"]["text"].as_str().unwrap();
        assert!(preview_text.starts_with("error header line"));
        assert!(value["preview"]["charsOmittedForContext"].as_u64().unwrap() > 0);
        // Plain text gets plain-text advice: "WHERE/LIMIT/maxRows" is
        // spreadsheet vocabulary and means nothing for shell output.
        let retrieval = value["retrieval"].as_str().unwrap();
        assert!(!retrieval.contains("WHERE/LIMIT"), "{retrieval}");
        assert!(retrieval.contains("head and tail"), "{retrieval}");
    }

    /// The defect: build and test output puts the verdict at the END, and a
    /// head-only clip dropped exactly that line.
    #[test]
    fn oversized_plain_text_keeps_the_last_line() {
        let mut text = String::new();
        for line in 0..40_000 {
            text.push_str(&format!("compiling module {line}\n"));
        }
        text.push_str("test result: FAILED. 3 passed; 1 failed");

        let projected = project(&text, Some("trh_shell"));
        assert!(
            projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4_096,
            "head+tail overshot: {}",
            projected.len()
        );
        let value: Value = serde_json::from_str(&projected).unwrap();
        let preview_text = value["preview"]["text"].as_str().unwrap();
        assert!(
            preview_text.starts_with("compiling module 0\n"),
            "head lost"
        );
        assert!(
            preview_text.ends_with("test result: FAILED. 3 passed; 1 failed"),
            "tail lost"
        );
        assert!(
            preview_text.contains("characters omitted from the middle"),
            "the gap must be marked, not silently joined"
        );

        // The omitted count reconciles with the extents it reports.
        let omitted = value["preview"]["charsOmittedForContext"].as_u64().unwrap() as usize;
        assert!(omitted > 0);
        let extents = &value["preview"]["textExtentBytes"];
        let head_end = extents["headEndsAtByte"].as_u64().unwrap() as usize;
        let tail_start = extents["tailStartsAtByte"].as_u64().unwrap() as usize;
        assert_eq!(extents["totalBytes"].as_u64().unwrap() as usize, text.len());
        assert!(head_end < tail_start && tail_start < text.len());
        assert_eq!(text[head_end..tail_start].chars().count(), omitted);

        // With a handle the advice is to page the omitted range, not to
        // re-run a query that has no WHERE clause.
        let retrieval = value["retrieval"].as_str().unwrap();
        assert!(retrieval.contains("result_slice"), "{retrieval}");
        assert!(retrieval.contains("trh_shell"), "{retrieval}");
        assert!(!retrieval.contains("WHERE/LIMIT"), "{retrieval}");
    }

    /// Under the budget nothing is invented: no marker, no counts, no
    /// extents — the text comes back exactly as it went in.
    #[test]
    fn plain_text_under_the_budget_is_unchanged() {
        let text = "short build output\nall good\n";
        let value = clipped_text_value(text);
        assert_eq!(value["text"], json!(text));
        assert!(value.get("charsOmittedForContext").is_none());
        assert!(value.get("textExtentBytes").is_none());

        // Right up to the head budget the payload still passes through whole.
        let at_budget = "a".repeat(TEXT_HEAD_BUDGET_BYTES);
        let value = clipped_text_value(&at_budget);
        assert_eq!(value["text"], json!(at_budget));
        assert!(value.get("charsOmittedForContext").is_none());
    }

    /// Multi-byte text must not be cut mid-character at EITHER end.
    #[test]
    fn head_and_tail_cuts_land_on_character_boundaries() {
        let text = "é".repeat(60_000);
        let value = clipped_text_value(&text);
        let preview_text = value["text"].as_str().unwrap();
        assert!(preview_text.starts_with('é'));
        assert!(preview_text.ends_with('é'));
        assert!(value["charsOmittedForContext"].as_u64().unwrap() > 0);
    }

    #[test]
    fn oversized_string_fields_clip_on_char_boundaries() {
        let payload = serde_json::to_string(&json!({
            "note": "é".repeat(40_000),
        }))
        .unwrap();
        let projected = project(&payload, None);
        let value: Value = serde_json::from_str(&projected).unwrap();
        let note = value["preview"]["note"].as_str().unwrap();
        assert!(note.chars().all(|c| c == 'é'));
        assert!(
            value["preview"]["noteCharsOmittedForContext"]
                .as_u64()
                .unwrap()
                > 0
        );
    }

    /// Thousands of individually-small fields cannot smuggle megabytes
    /// past the small-field pass.
    #[test]
    fn many_small_fields_are_still_bounded() {
        let mut map = Map::new();
        for i in 0..20_000 {
            map.insert(format!("k{i}"), json!("v"));
        }
        let payload = serde_json::to_string(&Value::Object(map)).unwrap();
        assert!(needs_projection(&payload));
        let projected = project(&payload, None);
        assert!(
            projected.len() <= MODEL_RESULT_BUDGET_BYTES + 4_096,
            "{}",
            projected.len()
        );
        assert!(serde_json::from_str::<Value>(&projected).is_ok());
    }
}
