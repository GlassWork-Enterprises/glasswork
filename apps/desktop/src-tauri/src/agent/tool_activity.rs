//! Compact, typed summaries for durable tool-result presentation.
//!
//! Raw results remain available to the model and trace. These summaries are
//! the stable interface consumed by every UI surface, so presentation never
//! needs to rediscover tool-specific result schemas.

use serde::Serialize;
use serde_json::{json, Value};
use std::path::Path;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserActionActivity {
    kind: &'static str,
    action: UserActionVerb,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    summary: String,
    details: Vec<String>,
    failed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum UserActionVerb {
    Review,
    Read,
    Update,
    Verify,
    Restore,
    Export,
    Create,
}

pub fn web_research(result: &str) -> Value {
    leading_json_value(result)
        .map(|root| web_research_summary(&root))
        .unwrap_or(Value::Null)
}

pub fn url_fetch(result: &str) -> Value {
    leading_json_value(result)
        .map(|root| url_fetch_summary(&root))
        .unwrap_or(Value::Null)
}

pub fn inspect(input: &Value, result: &str) -> Value {
    let Some(root) = leading_json_value(result) else {
        return Value::Null;
    };
    let kind = inspect_request_kind(input);
    if kind == "verify" {
        return artifact_verify(input, result);
    }

    let target = input.get("target").and_then(Value::as_str);
    if is_spreadsheet_result(target, &root) {
        let subject = spreadsheet_subject(input, &root);
        let mut details = Vec::new();
        let summary = match kind.as_str() {
            "map" => {
                details.push(
                    "Reviewed sheet structure, used ranges, formulas, and dependencies."
                        .to_string(),
                );
                "Mapped the workbook structure and calculation relationships.".to_string()
            }
            "query" | "sql" => {
                if let Some(count) = first_u64(&root, &["rowCount", "resultCount"]) {
                    details.push(format!("Returned {count} matching row(s)."));
                }
                "Queried the workbook for the requested values and formulas.".to_string()
            }
            "render" => {
                details.push("Rendered the selected range for visual review.".to_string());
                "Reviewed the workbook’s rendered layout and formatting.".to_string()
            }
            "check" | "audit" => {
                if let Some(rules) = root.get("checkedRules").and_then(Value::as_array) {
                    details.push(format!(
                        "Rules checked: {}. Omitted rules are not certified.",
                        rules
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if let Some(count) = first_u64(&root, &["findingCount"]) {
                    details.push(format!("Found {count} audit finding(s)."));
                }
                if root.get("complete").and_then(Value::as_bool) == Some(false) {
                    details.push(
                        "The audit is incomplete; continue from the returned cursor.".to_string(),
                    );
                }
                "Ran the requested workbook audit rules.".to_string()
            }
            _ => {
                if let Some(scope) = spreadsheet_scope(input, &root) {
                    details.push(format!("Reviewed {scope}."));
                }
                "Reviewed values, formulas, formatting, and workbook structure.".to_string()
            }
        };
        let action = if matches!(kind.as_str(), "check" | "audit") {
            UserActionVerb::Verify
        } else {
            UserActionVerb::Review
        };
        return user_action(action, subject, summary, details, false);
    }

    if target.is_some_and(|value| extension(value).as_deref() == Some("pdf")) {
        let mut details = Vec::new();
        if let Some(count) = first_u64(&root, &["pageCount", "pages"]) {
            details.push(format!("Read {count} page(s)."));
        }
        return user_action(
            UserActionVerb::Read,
            target.and_then(file_subject),
            "Read the document and extracted its available text.".to_string(),
            details,
            false,
        );
    }

    Value::Null
}

pub fn spreadsheet_edit(input: &Value, result: &str) -> Value {
    let Some(root) = leading_json_value(result) else {
        return Value::Null;
    };
    let subject = spreadsheet_subject(input, &root);
    let mut details = Vec::new();
    let (action, summary) =
        if let Some(operations) = input.get("operations").and_then(Value::as_array) {
            let count = operations.len();
            let sheets = operation_sheets(operations);
            if !sheets.is_empty() {
                details.push(format!("Updated sheet(s): {}.", sheets.join(", ")));
            }
            if let Some(changed) = first_u64(&root, &["changedCellCount", "changedCellsCount"]) {
                details.push(format!("Changed {changed} cell(s)."));
            }
            (
                UserActionVerb::Update,
                format!(
                    "Applied {count} workbook operation{} and recalculated affected formulas.",
                    if count == 1 { "" } else { "s" }
                ),
            )
        } else if input.get("restore").is_some() {
            (
                UserActionVerb::Restore,
                "Restored the workbook from its saved ledger state.".to_string(),
            )
        } else if input.get("export").is_some()
            || input.get("saveAs").is_some()
            || input.get("save_as").is_some()
        {
            if let Some(path) = first_text(&root, &["path", "outputPath", "exportPath"]) {
                details.push(format!("Saved to {}.", path));
            }
            (
                UserActionVerb::Export,
                "Exported the workbook to the requested file.".to_string(),
            )
        } else {
            (
                UserActionVerb::Create,
                "Created the workbook and initialized its first sheet.".to_string(),
            )
        };
    user_action(action, subject, summary, details, false)
}

pub fn artifact_verify(input: &Value, result: &str) -> Value {
    let Some(root) = leading_json_value(result) else {
        return Value::Null;
    };
    let path = first_text(&root, &["path"]).or_else(|| input.get("path").and_then(Value::as_str));
    let ok = root.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let mut details = Vec::new();
    if let Some(format) = first_text(&root, &["format"]) {
        details.push(format!(
            "Checked the {format} package and extracted content."
        ));
    }
    if let Some(expected) = root.get("expectedText").and_then(Value::as_array) {
        let found = expected
            .iter()
            .filter(|item| item.get("found").and_then(Value::as_bool) == Some(true))
            .count();
        details.push(format!(
            "Matched {found} of {} required text check(s).",
            expected.len()
        ));
    }
    if let Some(changed) = root
        .pointer("/preservation/changedFormulaCacheCount")
        .and_then(Value::as_u64)
        .filter(|count| *count > 0)
    {
        details.push(format!(
            "{changed} formula result(s) differ from the original workbook; review them."
        ));
    }
    for (key, label) in [
        ("sheetCount", "sheet"),
        ("pageCount", "page"),
        ("slideCount", "slide"),
    ] {
        let count = root
            .get("structure")
            .and_then(|value| value.get(key))
            .and_then(Value::as_u64);
        if let Some(count) = count {
            details.push(format!("Verified {count} {label}(s)."));
            break;
        }
    }
    // The timeout is named only when verify's guidance says it was the sole
    // failure; a timeout beside a failed check keeps the failed-check summary.
    let only_render_timed_out = root.get("guidance").and_then(Value::as_str)
        == Some(super::artifact_verify_tool::RENDER_TIMED_OUT_GUIDANCE);
    user_action(
        UserActionVerb::Verify,
        path.and_then(file_subject),
        if ok {
            "Verified package integrity, extracted content, and required checks."
        } else if only_render_timed_out {
            "Verification did not finish: the page renderer timed out, so the page was not \
             visually checked."
        } else {
            "Verification found one or more required checks that did not pass."
        }
        .to_string(),
        details,
        !ok,
    )
}

fn user_action(
    action: UserActionVerb,
    subject: Option<String>,
    summary: String,
    details: Vec<String>,
    failed: bool,
) -> Value {
    serde_json::to_value(UserActionActivity {
        kind: "user_action",
        action,
        subject,
        summary,
        details,
        failed,
    })
    .unwrap_or(Value::Null)
}

fn inspect_request_kind(input: &Value) -> String {
    match input.get("request") {
        Some(Value::String(kind)) => kind.trim().to_ascii_lowercase(),
        Some(Value::Object(request)) => request
            .get("type")
            .or_else(|| request.get("kind"))
            .and_then(Value::as_str)
            .map(|kind| kind.trim().to_ascii_lowercase())
            .or_else(|| request.keys().next().map(|key| key.to_ascii_lowercase()))
            .unwrap_or_else(|| "summary".to_string()),
        _ => "summary".to_string(),
    }
}

fn request_text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get("request")
        .and_then(Value::as_object)
        .and_then(|request| {
            request.get(key).or_else(|| {
                request
                    .values()
                    .find_map(|value| value.as_object().and_then(|nested| nested.get(key)))
            })
        })
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn is_spreadsheet_result(target: Option<&str>, root: &Value) -> bool {
    target.is_some_and(|value| {
        matches!(
            extension(value).as_deref(),
            Some("xlsx" | "xlsm" | "xls" | "xlsb" | "ods" | "csv")
        ) || value.starts_with("sheet_model_")
            || opaque_resource(value)
            || value.contains('!')
    }) || root.get("resourceId").and_then(Value::as_str).is_some()
        || first_text(root, &["sourcePath"]).is_some_and(|value| {
            matches!(
                extension(value).as_deref(),
                Some("xlsx" | "xlsm" | "xls" | "xlsb" | "ods" | "csv")
            )
        })
}

fn spreadsheet_subject(input: &Value, root: &Value) -> Option<String> {
    let operation_sheet = input
        .get("operations")
        .and_then(Value::as_array)
        .map(|operations| operation_sheets(operations))
        .filter(|sheets| sheets.len() == 1)
        .and_then(|sheets| sheets.into_iter().next());
    operation_sheet.or_else(|| {
        request_text(input, "sheet")
            .or_else(|| {
                input
                    .get("target")
                    .and_then(Value::as_str)
                    .and_then(|target| target.split('!').nth(1))
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            })
            .or_else(|| first_text(root, &["sheet", "sheetName"]))
            .map(ToOwned::to_owned)
            .or_else(|| {
                first_text(root, &["sourcePath"])
                    .and_then(file_subject)
                    .or_else(|| {
                        input
                            .get("target")
                            .and_then(Value::as_str)
                            .and_then(file_subject)
                    })
            })
    })
}

fn spreadsheet_scope(input: &Value, root: &Value) -> Option<String> {
    let sheet = request_text(input, "sheet").or_else(|| first_text(root, &["sheet", "sheetName"]));
    let range = request_text(input, "range").or_else(|| first_text(root, &["range"]));
    match (sheet, range) {
        (Some(sheet), Some(range)) => Some(format!("{sheet}!{range}")),
        (Some(sheet), None) => Some(format!("the {sheet} sheet")),
        (None, Some(range)) => Some(range.to_string()),
        (None, None) => None,
    }
}

fn operation_sheets(operations: &[Value]) -> Vec<String> {
    let mut sheets = Vec::new();
    for operation in operations {
        let sheet = first_text(operation, &["sheet_name", "sheetName", "sheet"]);
        if let Some(sheet) = sheet.filter(|sheet| !sheets.iter().any(|seen| seen == sheet)) {
            sheets.push(sheet.to_string());
        }
    }
    sheets
}

fn file_subject(value: &str) -> Option<String> {
    let target = value.split('!').next().unwrap_or(value);
    if opaque_resource(target) {
        return None;
    }
    Path::new(target)
        .file_stem()
        .and_then(|name| name.to_str())
        .map(|name| name.replace(['_', '-'], " "))
        .filter(|name| !name.trim().is_empty())
}

fn opaque_resource(value: &str) -> bool {
    let value = value
        .split(['!', '#', '/', ':'])
        .next()
        .unwrap_or(value)
        .trim();
    (value.len() >= 24 && value.chars().all(|character| character.is_ascii_hexdigit()))
        || value.starts_with("sheet_model_")
}

fn extension(value: &str) -> Option<String> {
    value
        .split('!')
        .next()
        .and_then(|path| Path::new(path).extension())
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

fn first_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_u64))
}

fn leading_json_value(value: &str) -> Option<Value> {
    let json_text = value
        .split_once("\n\nCiteable evidence (numbers are stable for this entire run):")
        .map_or(value, |(json, _)| json)
        .trim();
    let mut root: Value = serde_json::from_str(json_text).ok()?;
    if let Some(first) = root.as_array().and_then(|items| items.first()).cloned() {
        root = first;
    }
    if let Some(output) = root.get("output").and_then(Value::as_str) {
        let output = output
            .split_once("\n\nCiteable evidence (numbers are stable for this entire run):")
            .map_or(output, |(json, _)| json)
            .trim();
        if let Ok(parsed) = serde_json::from_str(output) {
            root = parsed;
        }
    }
    Some(root)
}

fn web_research_summary(root: &Value) -> Value {
    let query = root
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let results = root
        .get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut fetched_count = 0usize;
    let mut snippet_count = 0usize;
    let mut failed_count = 0usize;
    let mut sources = Vec::new();
    for entry in results {
        let status = entry
            .get("fetchStatus")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let has_text = entry
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty());
        let has_snippet = ["searchSnippet", "snippet"].iter().any(|key| {
            entry
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        });
        let outcome = if status == "fetched" || (status == "unknown" && has_text) {
            fetched_count += 1;
            "fetched"
        } else if has_snippet {
            snippet_count += 1;
            "snippet"
        } else {
            failed_count += 1;
            "failed"
        };
        if sources.len() < 8 {
            let reason = entry
                .get("error")
                .and_then(Value::as_str)
                .map(|value| preview(value, 120))
                .or_else(|| match status {
                    "timeout" => Some("Page fetch timed out".to_string()),
                    "blocked" => Some("Page blocked the fetch".to_string()),
                    "http_error" => entry
                        .get("status")
                        .and_then(Value::as_u64)
                        .map(|status| format!("HTTP {status}")),
                    _ => None,
                });
            sources.push(json!({
                "title": first_text(entry, &["title"]).unwrap_or("Web result"),
                "url": first_text(entry, &["canonicalUrl", "finalUrl", "url", "requestedUrl"]).unwrap_or_default(),
                "outcome": outcome,
                "reason": reason,
            }));
        }
    }
    json!({
        "kind": "web_research",
        "query": query,
        "resultCount": results.len(),
        "fetchedCount": fetched_count,
        "snippetCount": snippet_count,
        "failedCount": failed_count,
        "sources": sources,
    })
}

fn url_fetch_summary(root: &Value) -> Value {
    json!({
        "kind": "url_fetch",
        "title": first_text(root, &["title"]).unwrap_or("Web page"),
        "url": first_text(root, &["canonicalUrl", "finalUrl", "url", "requestedUrl"]).unwrap_or_default(),
        "status": root.get("status").and_then(Value::as_u64),
    })
}

fn first_text<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    })
}

fn preview(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let head = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_summary_survives_appended_citation_evidence() {
        let result = r#"{
            "query": "local embeddings",
            "results": [
                {"title":"Fetched page","canonicalUrl":"https://example.com/fetched","fetchStatus":"fetched","text":"Useful evidence"},
                {"title":"Slow page","url":"https://example.com/slow","fetchStatus":"timeout","snippet":"Search evidence","error":"Page fetch timed out"}
            ]
        }

Citeable evidence (numbers are stable for this entire run):

[1] Fetched page — https://example.com/fetched
Useful evidence"#;

        let activity = web_research(result);
        assert_eq!(activity["resultCount"], 2);
        assert_eq!(activity["fetchedCount"], 1);
        assert_eq!(activity["snippetCount"], 1);
        assert_eq!(activity["sources"][1]["outcome"], "snippet");
    }

    #[test]
    fn web_summary_counts_more_sources_than_it_previews() {
        let results = (0..10)
            .map(|index| {
                json!({
                    "title": format!("Source {index}"),
                    "url": format!("https://example.com/{index}"),
                    "fetchStatus": "fetched",
                    "text": "Evidence",
                })
            })
            .collect::<Vec<_>>();
        let activity = web_research(&json!({ "query": "test", "results": results }).to_string());
        assert_eq!(activity["resultCount"], 10);
        assert_eq!(activity["sources"].as_array().map(Vec::len), Some(8));
    }

    #[test]
    fn inspect_names_the_sheet_without_exposing_an_opaque_resource_id() {
        let input = json!({
            "target": "4ac89f71fd78467c89f42cd053ca55e9",
            "request": { "type": "summary", "sheet": "Depr Schedule", "range": "A1:H40" }
        });
        let result = json!({
            "resourceId": "4ac89f71fd78467c89f42cd053ca55e9",
            "sourcePath": "/tmp/operating-model.xlsx",
            "sheet": "Depr Schedule",
            "range": "A1:H40"
        })
        .to_string();

        let activity = inspect(&input, &result);
        assert_eq!(activity["kind"], "user_action");
        assert_eq!(activity["action"], "review");
        assert_eq!(activity["subject"], "Depr Schedule");
        assert_eq!(
            activity["summary"],
            "Reviewed values, formulas, formatting, and workbook structure."
        );
        assert!(!activity
            .to_string()
            .contains("4ac89f71fd78467c89f42cd053ca55e9"));
    }

    #[test]
    fn spreadsheet_edit_summarizes_the_action_and_preserves_sheet_scope() {
        let input = json!({
            "target": "sheet_model_01abc",
            "operations": [
                { "type": "set_cells", "sheet_name": "SG&A breakdown", "cells": [{"cell_ref":"B2","value":12}] },
                { "type": "set_number_format", "sheet_name": "SG&A breakdown", "range":"B2:B4", "number_format":"$#,##0" }
            ]
        });
        let result = json!({
            "resourceId": "sheet_model_01abc",
            "sourcePath": "/tmp/forecast.xlsx",
            "changedCellCount": 4
        })
        .to_string();

        let activity = spreadsheet_edit(&input, &result);
        assert_eq!(activity["action"], "update");
        assert_eq!(activity["subject"], "SG&A breakdown");
        assert_eq!(
            activity["summary"],
            "Applied 2 workbook operations and recalculated affected formulas."
        );
        assert_eq!(activity["details"][1], "Changed 4 cell(s).");
        assert_eq!(activity["failed"], false);
    }

    #[test]
    fn a_spreadsheet_edit_receipt_reads_the_same_as_the_full_grid_outcome() {
        use crate::agent::spreadsheet_model_tools::{edit_receipt, receipt_fixtures};
        // The model gets the compact receipt; the activity shown to the user
        // must not change because of it.
        let outcome = receipt_fixtures::outcome(vec![
            receipt_fixtures::block("Inputs", 2..=21, 2..=6, 0),
            receipt_fixtures::block("Model", 5..=14, 1..=7, 30),
        ]);
        // What the facade adds to either shape.
        let wrapped = |mut value: Value| {
            value["resourceId"] = json!("sheet_model_123");
            value["sourcePath"] = json!("/tmp/forecast_model.xlsx");
            value.to_string()
        };
        let full = wrapped(serde_json::to_value(&outcome).unwrap());
        let receipt = wrapped(edit_receipt(&outcome));

        let inputs = [
            json!({ "target": "sheet_model_123", "operations": [
                { "type": "set_cells", "sheet_name": "Inputs", "cells": [] },
                { "type": "set_cells", "sheet_name": "Model", "cells": [] }
            ]}),
            // No sheet in the call: the subject falls back to the RESULT.
            json!({ "target": "sheet_model_123", "operations": [{ "type": "undo" }] }),
        ];
        for input in &inputs {
            let activity = spreadsheet_edit(input, &receipt);
            assert_eq!(activity, spreadsheet_edit(input, &full), "{input}");
            assert_eq!(
                activity["details"].as_array().unwrap().last().unwrap(),
                "Changed 170 cell(s)."
            );
        }
        assert_eq!(
            spreadsheet_edit(&inputs[1], &receipt)["subject"],
            "forecast model"
        );
    }

    #[test]
    fn narrow_audit_names_its_scope_without_claiming_other_checks() {
        let activity = inspect(
            &json!({"target":"sheet_model_test", "request":"check"}),
            &json!({"modelId":"sheet_model_test", "checkedRules":["formula_error"], "findingCount":0, "complete":true}).to_string(),
        );
        assert_eq!(
            activity["summary"],
            "Ran the requested workbook audit rules."
        );
        assert!(activity["details"].as_array().unwrap().iter().any(
            |detail| detail == "Rules checked: formula_error. Omitted rules are not certified."
        ));
    }

    #[test]
    fn artifact_verification_surfaces_a_failed_user_action() {
        let input = json!({ "path": "/tmp/August bank statement.pdf" });
        let result = json!({
            "path": "/tmp/August bank statement.pdf",
            "ok": false,
            "format": "pdf",
            "structure": { "pageCount": 12 },
            "expectedText": [
                { "text": "Ending balance", "found": true },
                { "text": "Account holder", "found": false }
            ]
        })
        .to_string();

        let activity = artifact_verify(&input, &result);
        assert_eq!(activity["action"], "verify");
        assert_eq!(activity["subject"], "August bank statement");
        assert_eq!(activity["failed"], true);
        assert_eq!(
            activity["summary"],
            "Verification found one or more required checks that did not pass."
        );
        assert!(activity["details"].as_array().is_some_and(|details| details
            .iter()
            .any(|detail| detail == "Verified 12 page(s).")));
    }

    #[test]
    fn a_timed_out_render_names_the_timeout() {
        let input = json!({ "path": "/tmp/Memo.docx" });
        let result = |guidance: &str| {
            json!({
                "path": "/tmp/Memo.docx",
                "ok": false,
                "format": "docx",
                "render": { "status": "error", "timedOut": true },
                "guidance": guidance
            })
            .to_string()
        };

        let activity = artifact_verify(
            &input,
            &result(super::super::artifact_verify_tool::RENDER_TIMED_OUT_GUIDANCE),
        );
        assert_eq!(activity["failed"], true);
        assert_eq!(
            activity["summary"],
            "Verification did not finish: the page renderer timed out, so the page was not \
             visually checked."
        );
        // Beside a failed check, the timeout does not take the summary.
        let activity = artifact_verify(&input, &result("A required verification check failed."));
        assert_eq!(activity["failed"], true);
        assert_eq!(
            activity["summary"],
            "Verification found one or more required checks that did not pass."
        );
    }

    /// A correct workbook edit passes baseline verification, and the user
    /// still sees that formula results moved.
    #[test]
    fn baseline_verification_names_changed_formula_results() {
        let input = json!({ "path": "/tmp/model.xlsx", "baselinePath": "/tmp/source.xlsx" });
        let result = json!({
            "path": "/tmp/model.xlsx", "ok": true, "format": "xlsx",
            "preservation": { "ok": true, "reviewRequired": true, "changedFormulaCacheCount": 3 }
        })
        .to_string();
        let activity = artifact_verify(&input, &result);
        assert_eq!(activity["failed"], false);
        assert!(
            activity["details"]
                .as_array()
                .is_some_and(|details| details.iter().any(|detail| detail
                    == "3 formula result(s) differ from the original workbook; review them.")),
            "{activity}"
        );
    }
}
