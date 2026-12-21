use super::office_support::{
    extension_lower, non_empty_string, normalize_fields, office_binary, read_lenient_bool,
    OfficeToolContext, ARTIFACT_VERIFY_FIELD_ALIASES,
};
use super::pdf_tools::inspect_pdf_summary;
use super::tools::{Tool, ToolEffect, ToolOutcome, ToolResult};
use super::types::ToolCategory;
use super::workbook_tools::inspect_workbook;
use crate::security::sandbox::{FileOperation, FileSandbox};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::background_process::tokio_background as Command;

pub struct ArtifactVerifyTool {
    context: OfficeToolContext,
}

impl ArtifactVerifyTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            context: OfficeToolContext::new(sandbox, cwd),
        }
    }
}

#[async_trait]
impl Tool for ArtifactVerifyTool {
    fn name(&self) -> &str {
        "artifact_verify"
    }

    fn description(&self) -> &str {
        "Verify an Office/PDF artifact by checking existence, package integrity, extracted text, expected strings, page/slide/sheet counts, and requested local rendering/conversion. XLSX checks include missing formula caches and standard/extended charts; baselinePath compares an edited workbook with its original. This does not establish task coverage or financial correctness. PDF checks read one exact byte revision and return its hash; a changed file, parse/extraction failure, or requested render failure cannot pass. The render and renderPage fields describe what one preview covers. A rendered PPTX slide's layoutOracle compares GlassWork's preview text widths with a browser engine: it never changes ok, stale means not checked, and disagree is a GlassWork preview issue, not a deck defect. A failed required check must be fixed or reported, never removed merely to obtain ok:true."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        artifact_verify_parameters_schema()
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Read-only by default. If render=true, may write temporary or requested render outputs."
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let parsed = match parse_artifact_verify_input(&input) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let output_dir = parsed
            .output_dir
            .as_deref()
            .map(|value| self.context.resolve(value));
        let path = self.context.resolve(&parsed.path);
        if let Err(error) = self.context.check(&path, FileOperation::Read) {
            return ToolResult::error(error);
        }
        let baseline = parsed
            .baseline_path
            .as_deref()
            .map(|value| self.context.resolve(value));
        if let Some(baseline) = &baseline {
            if let Err(error) = self.context.check(baseline, FileOperation::Read) {
                return ToolResult::error(error);
            }
            if !is_xlsx(&path) || !is_xlsx(baseline) {
                return ToolResult::error("baselinePath requires both path and baselinePath to be .xlsx or .xlsm workbooks");
            }
        }
        if let Some(dir) = output_dir.as_deref() {
            if let Err(error) = self.context.check(dir, FileOperation::Write) {
                return ToolResult::error(error);
            }
        }

        match verify_artifact_with_text_source(
            &path,
            &parsed.expected_text,
            parsed.render,
            output_dir.as_deref(),
            office_binary,
            crate::headless::status,
            parsed.render_page,
            parsed.text_source,
        )
        .await
        {
            Ok(mut value) => {
                if let Some(baseline) = baseline {
                    let comparison =
                        crate::spreadsheet::package_integrity::inspect_workbook_integrity(
                            &baseline,
                        )
                        .and_then(|before| {
                            crate::spreadsheet::package_integrity::inspect_workbook_integrity(&path)
                                .map(|after| after.compare(&before))
                        })
                        .unwrap_or_else(|error| serde_json::json!({"ok": false, "error": error}));
                    if comparison["ok"] != true {
                        value["ok"] = serde_json::json!(false);
                        value["guidance"] = serde_json::json!(VERIFY_FAILED_GUIDANCE);
                    } else if value["ok"] == true && comparison["reviewRequired"] == true {
                        value["guidance"] = serde_json::json!(RECALCULATED_VALUES_GUIDANCE);
                    }
                    value["baselinePath"] = serde_json::json!(baseline);
                    value["preservation"] = comparison;
                }
                let images = artifact_render_images(&value);
                let mut result = ToolResult::ok(value);
                result.images = images;
                result
            }
            Err(error) => ToolResult::error(error),
        }
    }

    fn outcome(&self, input: &Value, result: &ToolResult) -> ToolOutcome {
        ToolOutcome {
            effects: result
                .output
                .as_deref()
                .and_then(|output| serde_json::from_str::<Value>(output).ok())
                .and_then(|receipt| {
                    let path = self.context.resolve(receipt.get("path")?.as_str()?);
                    artifact_text_checks(&receipt, path)
                })
                .into_iter()
                .collect(),
            activity: result
                .output
                .as_deref()
                .map(|output| super::tool_activity::artifact_verify(input, output))
                .unwrap_or(Value::Null),
            ..ToolOutcome::default()
        }
    }
}

pub(crate) fn artifact_text_checks(receipt: &Value, path: PathBuf) -> Option<ToolEffect> {
    let checks = receipt
        .get("expectedText")?
        .as_array()?
        .iter()
        .filter_map(|check| {
            Some((
                check.get("text")?.as_str()?.to_string(),
                check.get("found")?.as_bool()?,
            ))
        })
        .collect();
    Some(ToolEffect::ArtifactTextChecks { path, checks })
}

pub(super) fn artifact_verify_parameters_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "The artifact file to verify (.xlsx, .docx, .pptx, .pdf, ...)." },
            "baselinePath": { "type": "string", "description": "Original .xlsx/.xlsm workbook for preservation comparison. Checks scalar values/types, retained parts, sheet/formula cells, missing/error caches, and changed cache types/values (numeric tolerance 1e-12). Dropped parts, removed formulas, lost caches, new errors and results that became text (a number, boolean or error that now holds text or a blank) fail preservation. Scalar changes, additions/removals and other changed formula results pass with reviewRequired:true; preservation.changedScalars, addedScalars and changedFormulaCaches sample them. Confirm each follows from the requested edits and disclose material changes. This does not identify intended edits or establish financial correctness or task completeness." },
            "expectedText": { "type": "array", "items": { "type": "string" }, "description": "Optional body/page text checks. On a PDF, a string the page text lacks is also matched against text and choice form field values; the check then reports foundIn:\"form_field\" and field. Checkbox and radio states, annotation contents and DOCX image alt text are not checked: reopen a saved PDF with open_pdf, then inspect_pdf with its pdf_id and revision and query:{kind:'forms'} or query:{kind:'annotations',page:1}. For text drawn into PDF images, textSource:ocr checks rendered pixels. Whitespace runs are equivalent for prose probes; case and punctuation must match. Check DOCX alt text with inspect_docx query:image_placements and image content visually. Prose strings must appear as substrings. Numeric-only strings require a complete numeric token with the requested sign; -1 never matches -104, and 1 never matches -1, 1,000, 1.5 or 1e3. A display-formatted number (\"$1,313,963.90\", \"7.50%\") also matches its raw stored value (1313963.9, 0.075) because spreadsheet extraction renders numeric cells unformatted. Formatted probes ($, %, 1.47x) also match exact saved Excel displays, reported as foundIn:formatted_cell with sheet/cell; this does not prove formula freshness. Plain raw numeric probes remain strict. Raw numeric matches allow at most four representable floating-point steps, reported as numericToleranceUlps." },
            "textSource": {"type": "string", "enum": ["selectable", "ocr"], "default": "selectable", "description": "PDF only: selectable checks the stored text layer; ocr checks text recognized from rendered pixels of the exact saved revision (up to 50 pages), with backend/confidence reported. Use ocr for image-backed flyers, never add tiny/invisible text to satisfy verification. OCR is fallible; review the returned render as well. Other formats use selectable."},
            "render": { "type": "boolean", "description": "If true, the selected page must render for ok:true. One preview covers renderPage (default 1) only; it is not a visual correctness or hidden-content-removal check." },
            "renderPage": { "type": "integer", "minimum": 1, "maximum": 10000, "default": 1, "description": "One-based PDF/converted Office page (or slide) to preview; requires render:true. The result covers this page only. Use the returned PDF path and pageCount to inspect remaining pages without converting the Office file again." },
            "outputDir": { "type": "string", "description": "Optional directory for render outputs. Office conversions use a unique child directory so later-page inspection refers to the same conversion." }
        },
        "required": ["path"]
    })
}

const VERIFY_FAILED_GUIDANCE: &str = "A required verification check failed. Fix the artifact or report the mismatch; do not remove or weaken the failed check merely to obtain ok:true.";

/// A baseline comparison whose only differences are changed formula results
/// that did not become text is a passing verify: recalculation and filled
/// placeholders are what a correct edit does.
/// "Fix the artifact" there sent a correct edit toward being undone.
const RECALCULATED_VALUES_GUIDANCE: &str = "Every required check passed. Saved cell values or formula results differ from baselinePath (preservation.changedScalars, addedScalars and changedFormulaCaches sample them): confirm each follows from your edits and name the material changes to the user. A change you did not intend is a mismatch to fix or report.";

/// A requested render this machine has no renderer for can never pass, so
/// "do not weaken the failed check" left the model no honest move: a real
/// run dropped the render silently and told the user the memo had passed.
/// The result stays ok:false; this names the one remedy and what to disclose.
const RENDER_UNAVAILABLE_GUIDANCE: &str = "Every other check passed. The only failure is the requested render: no renderer for this format is installed on this machine, so it cannot succeed here. Re-run verify without render, and tell the user plainly that the artifact was not visually checked. Dropping a render this machine cannot perform is not weakening a failed check.";

/// A render that ran out of time says nothing about the artifact: the one
/// live timeout was soffice waiting on a macOS consent prompt, and its retry
/// rendered in 26 s (run_a4409f17). The result stays ok:false; this allows
/// one retry and names what to disclose if that times out too.
pub(super) const RENDER_TIMED_OUT_GUIDANCE: &str = "Every other check passed. The renderer timed out, which may not be the artifact's fault. Retry once; if it times out again, re-run verify without render and tell the user the artifact was not visually checked. Dropping a render that timed out twice is not weakening a failed check.";

/// Guidance for an ok:false result. `checks_ok` is every term of `ok` except
/// the render, handed over by the verify path that computed it, so the
/// render-unavailable and render-timed-out texts apply only when the render
/// is the sole failure and can never excuse a real one.
fn failure_guidance(checks_ok: bool, render: &Value) -> &'static str {
    let render_unavailable = render.get("status").and_then(Value::as_str) == Some("unavailable");
    let render_timed_out = render.get("timedOut") == Some(&Value::Bool(true));
    if checks_ok && render_unavailable {
        RENDER_UNAVAILABLE_GUIDANCE
    } else if checks_ok && render_timed_out {
        RENDER_TIMED_OUT_GUIDANCE
    } else {
        VERIFY_FAILED_GUIDANCE
    }
}

/// When artifact_verify produced a page render, attach the PNG so the model
/// can see the artifact, not just read its path. The loading, the byte cap
/// and the degrade-quietly behaviour live in `agent::render`, shared with
/// every other substrate's render verb.
pub(crate) fn artifact_render_images(
    result: &serde_json::Value,
) -> Option<Vec<crate::llm::ImageContent>> {
    let render = result.get("render")?;
    if render.get("status").and_then(|value| value.as_str()) != Some("rendered") {
        return None;
    }
    let path = render
        .get("pagePngPath")
        .or_else(|| render.get("path"))
        .and_then(|value| value.as_str())?;
    super::render::attach_render_image(path)
}

/// Worked example call shown in every artifact_verify validation error,
/// mirroring `DOCX_EDIT_EXAMPLE`: a 0ms rejection must teach the correct
/// shape, not just name the failure. Named const so tests can hold the
/// teaching honest. A PDF, because its render works on every machine: a DOCX
/// example with "render":true cannot pass where LibreOffice is absent.
pub(crate) const ARTIFACT_VERIFY_EXAMPLE: &str =
    r#"{"path":"report.pdf","expectedText":["Q2 Revenue"],"render":true}"#;

fn artifact_verify_teach(problems: &[String]) -> String {
    format!(
        "{}. Valid example call: {ARTIFACT_VERIFY_EXAMPLE} (only 'path' is required; \
         'expectedText' lists strings that must appear in the extracted text; 'render' \
         requires a page render to succeed, so omit it for DOCX/XLSX where LibreOffice \
         is not installed; 'outputDir' sets where render outputs go)",
        problems.join("; ")
    )
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum VerificationTextSource {
    #[default]
    Selectable,
    Ocr,
}

/// Validated input for one artifact_verify call.
#[derive(Debug)]
pub(crate) struct ArtifactVerifyInput {
    pub(crate) path: String,
    pub(crate) expected_text: Vec<String>,
    pub(crate) render: bool,
    pub(crate) render_page: usize,
    pub(crate) output_dir: Option<String>,
    pub(crate) baseline_path: Option<String>,
    text_source: VerificationTextSource,
}

/// Pure input validation for artifact_verify; same contract as
/// `parse_docx_edit_input`: fold aliases onto canonical fields, report
/// EVERY problem at once, show a worked example. `pub(crate)` so the
/// loop's circuit-breaker tests can exercise the real error text.
pub(crate) fn parse_artifact_verify_input(
    input: &serde_json::Value,
) -> Result<ArtifactVerifyInput, String> {
    let mut input = input.clone();
    normalize_fields(&mut input, ARTIFACT_VERIFY_FIELD_ALIASES);
    let mut problems = Vec::new();
    let path = non_empty_string(&input, "path");
    if path.is_none() {
        problems.push(
            "Missing 'path' (the artifact file to verify, e.g. the .xlsx/.docx/.pptx/.pdf \
             you just wrote)"
                .to_string(),
        );
    }
    let expected_text = expected_text_list(input.get("expectedText"), &mut problems);
    let text_source = match input.get("textSource") {
        None => VerificationTextSource::Selectable,
        Some(value) => match serde_json::from_value::<VerificationTextSource>(value.clone()) {
            Ok(source) => source,
            Err(_) => {
                problems.push("Invalid 'textSource': use 'selectable' or 'ocr'".into());
                VerificationTextSource::Selectable
            }
        },
    };
    if text_source == VerificationTextSource::Ocr
        && path
            .as_deref()
            .is_none_or(|path| extension_lower(Path::new(path)).as_deref() != Some("pdf"))
    {
        problems.push("textSource:'ocr' requires a PDF path".into());
    }
    let render = read_lenient_bool(&input, "render").unwrap_or(false);
    let render_page = match input.get("renderPage") {
        None => 1,
        Some(value) => match value.as_u64().filter(|page| (1..=10_000).contains(page)) {
            Some(page) if render => page as usize,
            _ => {
                problems.push(
                    "renderPage must be an integer from 1 to 10000 and requires render:true".into(),
                );
                1
            }
        },
    };
    let baseline_path = match input
        .get("baselinePath")
        .or_else(|| input.get("baseline_path"))
    {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) if !path.trim().is_empty() => Some(path.trim().to_string()),
        Some(_) => {
            problems.push("Invalid 'baselinePath' (must be a non-empty path to the original .xlsx/.xlsm workbook)".to_string());
            None
        }
    };
    if !problems.is_empty() {
        return Err(artifact_verify_teach(&problems));
    }
    Ok(ArtifactVerifyInput {
        // Guarded above: a missing path is already a reported problem.
        path: path.unwrap_or_default(),
        expected_text,
        render,
        render_page,
        output_dir: non_empty_string(&input, "outputDir"),
        baseline_path,
        text_source,
    })
}

fn is_xlsx(path: &Path) -> bool {
    matches!(extension_lower(path).as_deref(), Some("xlsx" | "xlsm"))
}

/// `expectedText` accepts an array of strings or one bare string (a single
/// containment probe): models frequently send one string, and silently
/// ignoring it would report "verified" without checking anything. Numbers
/// coerce to their display text (a revenue figure is a legitimate probe).
fn expected_text_list(
    value: Option<&serde_json::Value>,
    problems: &mut Vec<String>,
) -> Vec<String> {
    match value {
        None | Some(serde_json::Value::Null) => Vec::new(),
        // A blank probe matched everything, even an empty text layer, and
        // reported a check that never ran as passed. Refuse it in either
        // shape rather than guess whether "no checks" was meant.
        Some(serde_json::Value::String(text)) if text.trim().is_empty() => {
            problems.push(blank_probe_problem("'expectedText'"));
            Vec::new()
        }
        Some(serde_json::Value::String(text)) => vec![text.trim().to_string()],
        Some(serde_json::Value::Array(items)) => {
            let mut probes = Vec::new();
            for (index, item) in items.iter().enumerate() {
                match item {
                    serde_json::Value::String(text) if text.trim().is_empty() => {
                        problems.push(blank_probe_problem(&format!("'expectedText'[{index}]")))
                    }
                    serde_json::Value::String(text) => probes.push(text.clone()),
                    serde_json::Value::Number(number) => probes.push(number.to_string()),
                    _ => problems.push(format!("'expectedText'[{index}] must be a string")),
                }
            }
            probes
        }
        Some(_) => {
            problems.push(
                "Invalid 'expectedText' (must be an array of strings to look for in the \
                 artifact's extracted text)"
                    .to_string(),
            );
            Vec::new()
        }
    }
}

fn blank_probe_problem(field: &str) -> String {
    format!(
        "{field} is blank; list only text that must appear in the artifact \
         (omit expectedText to run no text checks)"
    )
}

#[cfg(test)]
pub(crate) async fn verify_artifact(
    path: &Path,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
) -> Result<serde_json::Value, String> {
    verify_artifact_with_office(path, expected_text, render, output_dir, office_binary).await
}

/// `find_office` is the LibreOffice probe, passed in so a test can verify a
/// real file the way a machine without LibreOffice would, without depending
/// on what is installed where the tests run.
#[cfg(test)]
async fn verify_artifact_with_office(
    path: &Path,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
    find_office: fn() -> Option<&'static str>,
) -> Result<serde_json::Value, String> {
    verify_artifact_with_render_page(path, expected_text, render, output_dir, find_office, 1).await
}

#[cfg(test)]
async fn verify_artifact_with_render_page(
    path: &Path,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
    find_office: fn() -> Option<&'static str>,
    render_page: usize,
) -> Result<Value, String> {
    verify_artifact_with_text_source(
        path,
        expected_text,
        render,
        output_dir,
        find_office,
        no_browser,
        render_page,
        VerificationTextSource::Selectable,
    )
    .await
}

/// The browser probe unit tests verify with: none installed, so no test
/// launches one.
#[cfg(test)]
fn no_browser() -> crate::headless::ChromiumStatus {
    crate::headless::ChromiumStatus::NotInstalled {
        revision: crate::headless::chromium::PINNED_REVISION,
        approx_mb: crate::headless::chromium::APPROX_DOWNLOAD_MB,
    }
}

/// `find_chromium` probes for the browser a slide's layout check may use;
/// it must never start a download (`crate::headless::status`).
#[allow(clippy::too_many_arguments)]
async fn verify_artifact_with_text_source(
    path: &Path,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
    find_office: fn() -> Option<&'static str>,
    find_chromium: fn() -> crate::headless::ChromiumStatus,
    render_page: usize,
    text_source: VerificationTextSource,
) -> Result<Value, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| super::tools::read_failure_message(path, &error))?;
    // macOS privacy controls allow the stat above but refuse the open. One
    // probe before any format's reader names that block the same way for
    // every kind, instead of as each reader's raw EPERM.
    std::fs::File::open(path).map_err(|error| {
        format!(
            "Could not open file: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let ext = extension_lower(path).unwrap_or_else(|| "file".to_string());
    if ext == "pdf" {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("Could not read PDF for verification: {error}"))?;
        let mut result = verify_pdf_snapshot_with_text_source(
            path,
            bytes,
            expected_text,
            render,
            output_dir,
            render_page,
            text_source,
        );
        // pdfium both parses and renders a PDF, so its render is never
        // "unavailable": every failed PDF verify is a real failure.
        if result["ok"] == false {
            result["guidance"] = serde_json::json!(VERIFY_FAILED_GUIDANCE);
        }
        return Ok(result);
    }
    let package = if matches!(
        ext.as_str(),
        "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "potx"
    ) {
        match zip::ZipArchive::new(
            std::fs::File::open(path)
                .map_err(|error| format!("Could not open package: {error}"))?,
        ) {
            // Opening the zip is not enough: a part Excel, Word or
            // PowerPoint cannot parse (a raw control character, an unbound
            // prefix) makes the file unreadable there.
            Ok(mut archive) => {
                let part_count = archive.len();
                // The expansion budget every package reader applies; the
                // GlassDocx and GlassSlides engines use the same 512 MiB.
                let budget = crate::spreadsheet::operation::DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES;
                match crate::ooxml::first_malformed_part(&mut archive, budget) {
                    Ok(None) => serde_json::json!({ "ok": true, "partCount": part_count }),
                    Ok(Some(problem)) => serde_json::json!({
                        "ok": false,
                        "partCount": part_count,
                        "error": format!("Malformed XML part {problem}"),
                    }),
                    Err(error) => {
                        serde_json::json!({ "ok": false, "partCount": part_count, "error": error })
                    }
                }
            }
            Err(error) => serde_json::json!({ "ok": false, "error": error.to_string() }),
        }
    } else {
        serde_json::json!({ "ok": true, "partCount": null })
    };
    let slides_document = matches!(ext.as_str(), "pptx" | "pptm" | "potx").then(|| {
        std::fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                crate::glass_slides::SlidesDocument::open(bytes).map_err(|error| error.to_string())
            })
    });
    let extraction = if let Some(document) = &slides_document {
        document
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|document| document.plain_text().map_err(|error| error.to_string()))
    } else {
        crate::document_extract::extract_local_document(&path.to_string_lossy()).await
    };
    let extracted = extraction.as_deref().unwrap_or_default();
    let mut expected = expected_text_checks(extracted, expected_text);
    if package["ok"] == true && matches!(ext.as_str(), "xlsx" | "xlsm") {
        supplement_saved_number_displays(path, &mut expected);
    }
    let structure = artifact_structure(path, &ext);
    let number_formats = verify_authored_number_formats(path, &ext);
    let render_result = if render {
        try_render_artifact(path, output_dir, find_office, render_page).await
    } else {
        serde_json::json!({ "requested": false })
    };
    // A rendered slide's text layout checked in a browser engine, only with
    // a browser already installed. It checks the preview's own measurement,
    // not the file, so it never changes `ok`.
    let layout_oracle = match (&slides_document, render) {
        (Some(Ok(document)), true) => {
            Some(slides_layout_oracle(document, render_page.saturating_sub(1), find_chromium).await)
        }
        _ => None,
    };
    // Every check except the render. `ok` and the failure guidance both read
    // this one value, so a check added here can never be excused as "only
    // the render failed".
    let checks_ok = slides_document
        .as_ref()
        .is_none_or(|document| document.is_ok())
        && package
            .get("ok")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        && expected.iter().all(|item| {
            item.get("found")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
        })
        && number_formats
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        && extraction.is_ok()
        && structure.get("error").is_none()
        && (!is_xlsx(path)
            || (structure["integrity"].get("error").is_none()
                && structure["integrity"]["missingFormulaCacheCount"].as_u64() == Some(0)));
    let ok = checks_ok && render_check_passed(&render_result);
    let guidance = (!ok).then(|| failure_guidance(checks_ok, &render_result));
    let mut result = serde_json::json!({
        "path": path.to_string_lossy(),
        "ok": ok,
        "fileSize": metadata.len(),
        "format": ext,
        "package": package,
        "structure": structure,
        "numberFormats": number_formats,
        "extractedCharCount": extracted.chars().count(),
        "extraction": extraction_status(&extraction),
        "expectedText": expected,
        "render": render_result,
    });
    if let Some(layout_oracle) = layout_oracle {
        result["layoutOracle"] = layout_oracle;
    }
    if let Some(guidance) = guidance {
        result["guidance"] = serde_json::json!(guidance);
    }
    Ok(result)
}

/// The browser-engine check of slide `slide_index`'s measured text lines
/// (`glass_slides_oracle`) in the browser `find_chromium` probes: `stale`
/// unless it is `Ready`, and never a download. The browser's bounded wait
/// runs off the async runtime.
async fn slides_layout_oracle(
    document: &crate::glass_slides::SlidesDocument,
    slide_index: usize,
    find_chromium: fn() -> crate::headless::ChromiumStatus,
) -> Value {
    let input = match crate::glass_slides_oracle::prepare(document, slide_index) {
        Ok(input) => input,
        Err(error) => return serde_json::json!({ "status": "error", "error": error }),
    };
    tokio::task::spawn_blocking(move || crate::glass_slides_oracle::check(input, find_chromium))
        .await
        .map_err(|error| error.to_string())
        .and_then(|report| serde_json::to_value(report).map_err(|error| error.to_string()))
        .unwrap_or_else(|error| serde_json::json!({ "status": "error", "error": error }))
}

fn normalized_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A rounded display must be backed by the saved cell's format, never a
/// widened raw-number tolerance. Plain numeric probes retain their strict
/// raw-value contract. A hit reports the cell and does not prove freshness.
fn supplement_saved_number_displays(path: &Path, expected: &mut [Value]) {
    if !expected.iter().any(|check| {
        check["found"] == false
            && check["text"].as_str().is_some_and(|needle| {
                !needle.trim().is_empty() && !is_numeric_only_needle(needle.trim())
            })
    }) {
        return;
    }
    let Ok(displays) = crate::spreadsheet::package_integrity::saved_number_displays(path) else {
        return;
    };
    for check in expected {
        if check["found"] != false {
            continue;
        }
        let Some(needle) = check["text"].as_str() else {
            continue;
        };
        if needle.trim().is_empty() || is_numeric_only_needle(needle.trim()) {
            continue;
        }
        if let Some(((sheet, cell), display)) = displays
            .iter()
            .find(|(_, display)| normalized_whitespace(display) == normalized_whitespace(needle))
        {
            check["found"] = serde_json::json!(true);
            check["foundIn"] = serde_json::json!("formatted_cell");
            check["sheet"] = serde_json::json!(sheet);
            check["cell"] = serde_json::json!(cell);
            check["displayText"] = serde_json::json!(display);
            check["scope"] = serde_json::json!(
                "Saved numeric value formatted with its saved Excel code; freshness not verified."
            );
        }
    }
}

fn expected_text_checks(extracted: &str, expected_text: &[String]) -> Vec<Value> {
    expected_text
        .iter()
        .map(|needle| {
            // Parsing refuses blank probes; a blank needle that reaches this
            // point still never counts as found, because "" is in every text.
            if normalized_whitespace(needle).is_empty() {
                return serde_json::json!({"text": needle, "found": false});
            }
            let exact = if is_numeric_only_needle(needle.trim())
                || numeric_needle_value(needle).is_some()
            {
                contains_numeric_token(extracted, needle.trim())
            } else {
                extracted.contains(needle)
                    || normalized_whitespace(extracted).contains(&normalized_whitespace(needle))
            };
            let numeric = if exact {
                None
            } else {
                numeric_needle_form(needle).filter(|form| {
                    contains_numeric_token(extracted, form)
                        || contains_near_numeric_token(extracted, form)
                })
            };
            let mut item = serde_json::json!({"text": needle, "found": exact || numeric.is_some()});
            if let Some(form) = numeric {
                if !contains_numeric_token(extracted, &form) {
                    item["numericToleranceUlps"] = serde_json::json!(NUMERIC_TOKEN_ULPS);
                }
                item["matchedAsNumber"] = serde_json::json!(form);
            }
            item
        })
        .collect()
}

/// A page-text miss that a text or choice field's value holds. Checkbox and
/// radio states read "true"/"false" and are not text, so they never match.
fn match_form_field_values(checks: &mut [Value], document: &crate::glass_pdf::PdfDocument) {
    use crate::glass_pdf::FormFieldKind;
    if checks.iter().all(|check| check["found"] == true) {
        return;
    }
    let Ok(fields) = document.form_fields() else {
        return;
    };
    let values: Vec<(String, String)> = fields
        .into_iter()
        .filter(|field| {
            matches!(
                field.kind,
                FormFieldKind::Text | FormFieldKind::ComboBox | FormFieldKind::ListBox
            )
        })
        .filter_map(|field| Some((field.name, field.value.filter(|value| !value.is_empty())?)))
        .collect();
    for check in checks.iter_mut().filter(|check| check["found"] == false) {
        let needle = check["text"].as_str().unwrap_or_default().to_string();
        for (name, value) in &values {
            let mut hit = expected_text_checks(value, std::slice::from_ref(&needle)).remove(0);
            if hit["found"] == true {
                hit["foundIn"] = serde_json::json!("form_field");
                hit["field"] = serde_json::json!(name);
                *check = hit;
                break;
            }
        }
    }
}

/// Numeric-only expectations must not take the prose substring shortcut.
/// Keep their literal spelling (including exponents); numeric fallback below
/// remains conservative about display formats and weak one-digit probes.
fn is_numeric_only_needle(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-', '\u{2212}']).unwrap_or(text);
    let mut pieces = unsigned.split(['e', 'E']);
    let mantissa = pieces.next().unwrap_or_default();
    if !valid_grouped_number(mantissa) {
        return false;
    }
    if let Some(exponent) = pieces.next() {
        let exponent = exponent
            .strip_prefix(['+', '-', '\u{2212}'])
            .unwrap_or(exponent);
        if exponent.is_empty() || !exponent.chars().all(|ch| ch.is_ascii_digit()) {
            return false;
        }
    }
    pieces.next().is_none()
}

fn extraction_status(extraction: &Result<String, String>) -> Value {
    match extraction {
        Ok(_) => serde_json::json!({"ok": true}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

fn render_check_passed(render: &Value) -> bool {
    render.get("requested").and_then(Value::as_bool) == Some(false)
        || render.get("status").and_then(Value::as_str) == Some("rendered")
}

/// Selectable-text verification of page 1, the tests' shorthand.
#[cfg(test)]
fn verify_pdf_snapshot(
    path: &Path,
    bytes: Vec<u8>,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
) -> Value {
    verify_pdf_snapshot_with_page(path, bytes, expected_text, render, output_dir, 1)
}

#[cfg(test)]
fn verify_pdf_snapshot_with_page(
    path: &Path,
    bytes: Vec<u8>,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
    render_page: usize,
) -> Value {
    verify_pdf_snapshot_with_text_source(
        path,
        bytes,
        expected_text,
        render,
        output_dir,
        render_page,
        VerificationTextSource::Selectable,
    )
}

/// Parsing, extraction and rendering all consume the same owned revision.
/// `inspect_pdf` reports a file GlassPDF cannot open instead of failing on
/// it (and scans raw bytes when PDFium is missing), so it is not a
/// verification gate.
fn verify_pdf_snapshot_with_text_source(
    path: &Path,
    bytes: Vec<u8>,
    expected_text: &[String],
    render: bool,
    output_dir: Option<&Path>,
    render_page: usize,
    text_source: VerificationTextSource,
) -> Value {
    let revision = crate::glass_pdf::PdfRevision::of(&bytes);
    let document = crate::glass_pdf::PdfDocument::open(bytes.clone()).map_err(String::from);
    let selectable = document
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|document| document.plain_text().map_err(String::from));
    let ocr = (text_source == VerificationTextSource::Ocr).then(|| {
        document.as_ref().map_err(Clone::clone).and_then(|document| {
            if document.page_count() > 50 {
                return Err("OCR verification supports at most 50 pages; split the PDF into bounded parts first".into());
            }
            ocr_pdf_snapshot(&bytes)
        })
    });
    let extraction = match &ocr {
        Some(result) => result
            .as_ref()
            .map(|ocr| ocr.text.clone())
            .map_err(Clone::clone),
        None => selectable.clone(),
    };
    let extracted = extraction.as_deref().unwrap_or_default();
    let mut expected = expected_text_checks(extracted, expected_text);
    if text_source == VerificationTextSource::Selectable {
        if let Ok(document) = &document {
            match_form_field_values(&mut expected, document);
        }
    }
    let render_result = if !render {
        serde_json::json!({"requested": false})
    } else {
        match &document {
            Ok(document) => render_pdf_snapshot(document, output_dir, render_page),
            Err(error) => {
                serde_json::json!({"requested": true, "status": "not_run", "error": error})
            }
        }
    };
    let parsed = match &document {
        Ok(document) => {
            serde_json::json!({"ok": true, "parser": "pdfium", "pageCount": document.page_count()})
        }
        Err(error) => serde_json::json!({"ok": false, "parser": "pdfium", "error": error}),
    };
    let ok = document.is_ok()
        && extraction.is_ok()
        && expected.iter().all(|item| item["found"] == true)
        && render_check_passed(&render_result);
    let mut result = serde_json::json!({
        "path": path.to_string_lossy(), "format": "pdf", "ok": ok,
        "fileSize": revision.byte_size, "package": parsed,
        "structure": {"pageCount": document.as_ref().ok().map(|document| document.page_count()), "readerAvailable": document.is_ok()},
        "numberFormats": {"required": false, "ok": true},
        "extraction": extraction_status(&extraction), "extractedCharCount": extracted.chars().count(),
        "expectedText": expected, "render": render_result,
        "selectableTextAvailable": selectable.as_ref().ok().map(|text| !text.trim().is_empty()),
        "verificationScope": {"text": if text_source == VerificationTextSource::Ocr { "ocr_rendered_pixels_all_pages" } else { "selectable_text_all_pages" }, "render": "selected_page_if_requested", "visualCorrectness": "not_checked", "hiddenContentRemoval": "not_checked"},
    });
    if let Some(ocr) = ocr {
        result["ocr"] = match ocr {
            Ok(ocr) => {
                serde_json::json!({"ok": true, "backend": ocr.backend, "pagesAttempted": ocr.pages, "confidence": ocr.ocr_confidence})
            }
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        };
    }
    if !ok
        && text_source == VerificationTextSource::Selectable
        && expected.iter().any(|check| check["found"] == false)
    {
        result["textCheckHint"] = serde_json::json!("expectedText checked selectable page text and PDF text and choice form field values. Checkbox and radio states and annotation contents are separate: reopen the saved file with open_pdf, then inspect_pdf with its pdf_id and revision and query:{kind:'forms'} or query:{kind:'annotations',page:1}; compare the exact requested values there. For text actually drawn into images, verify the same expectations with textSource:'ocr' and render:true; review the render. Never add tiny/invisible duplicate text to make checks pass.");
    }
    bind_pdf_verification_to_current_file(path, &revision, result)
}

/// OCR reads a temporary copy of the captured bytes, never a second live
/// path revision. The ordinary revision guard still checks the original.
fn ocr_pdf_snapshot(bytes: &[u8]) -> Result<crate::document_extract::PdfTextFallback, String> {
    use std::io::Write as _;
    let mut snapshot = tempfile::Builder::new()
        .suffix(".pdf")
        .tempfile()
        .map_err(|error| format!("Could not create OCR snapshot: {error}"))?;
    snapshot
        .write_all(bytes)
        .map_err(|error| format!("Could not write OCR snapshot: {error}"))?;
    let mut ocr = crate::document_extract::extract_pdf_ocr_with_backend(
        &snapshot.path().to_string_lossy(),
        Some(50),
    )?;
    ocr.text = strip_ocr_page_markers(&ocr.text);
    Ok(ocr)
}

/// Every OCR backend prefixes each page with a host-made `[page N]` line,
/// which ingestion relies on, so document_extract keeps it. Those lines are
/// not in the pixels: checked as-is, a probe of "1" or "page 2" matched the
/// host's own marker on any raster PDF of that many pages. A rendered line
/// that reads exactly "[page N]" is dropped too, which can only fail a
/// check, never pass one.
fn strip_ocr_page_markers(text: &str) -> String {
    text.lines()
        .filter(|line| {
            !line
                .trim()
                .strip_prefix("[page ")
                .and_then(|rest| rest.strip_suffix(']'))
                .is_some_and(|number| {
                    !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit())
                })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// artifact_verify renders the selected PDF page at this width; the model
/// cannot pick another.
const PDF_VERIFY_RENDER_WIDTH_PX: u32 = 1224;

fn render_pdf_snapshot(
    document: &crate::glass_pdf::PdfDocument,
    output_dir: Option<&Path>,
    page_number: usize,
) -> Value {
    use crate::glass_pdf::{PdfErrorKind, MAX_RENDER_PIXELS, RENDER_BUDGET_REFUSAL};
    // The core refuses a page over the pixel budget before it rasterizes
    // anything, and tells its caller to ask for a narrower render. This
    // caller has no width to offer, so it says what the model can do.
    // `LimitExceeded` is the pixel budget: the only limit a render has.
    let rendered = document
        .render_page(page_number, PDF_VERIFY_RENDER_WIDTH_PX)
        .map_err(|error| match error.kind {
            PdfErrorKind::LimitExceeded => format!(
                "{RENDER_BUDGET_REFUSAL}: page {page_number} at {PDF_VERIFY_RENDER_WIDTH_PX} px \
                 wide would be over limits.max_render_pixels ({MAX_RENDER_PIXELS} pixels). \
                 artifact_verify renders PDF pages at this fixed width, so it cannot preview a \
                 page this tall; verify its text instead. Nothing was rendered."
            ),
            _ => error.to_string(),
        });
    let result = rendered.and_then(|png| {
        let directory = output_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(crate::utils::tool_temp_dir);
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let path = directory.join(format!("glasswork-pdf-{}.png", uuid::Uuid::new_v4()));
        crate::utils::write_file_atomically(&path, &png)?;
        Ok(serde_json::json!({"requested": true, "status": "rendered", "backend": "pdfium", "path": path, "pageNumber": page_number, "pageCount": document.page_count(), "coverage": "selected_page_only"}))
    });
    result.unwrap_or_else(
        |error| serde_json::json!({"requested": true, "status": "error", "error": error}),
    )
}

/// Bind the result to bytes rather than the reader cache's fast size/mtime
/// stamp. A same-size rewrite between verification and return cannot pass.
fn bind_pdf_verification_to_current_file(
    path: &Path,
    revision: &crate::glass_pdf::PdfRevision,
    mut result: Value,
) -> Value {
    let current = std::fs::read(path).map(|bytes| crate::glass_pdf::PdfRevision::of(&bytes));
    let unchanged = current.as_ref().is_ok_and(|current| current == revision);
    result["revision"] = serde_json::json!(revision);
    result["revisionCheck"] = match current {
        Ok(current) => serde_json::json!({"ok": unchanged, "currentRevision": current}),
        Err(error) => serde_json::json!({"ok": false, "error": error.to_string()}),
    };
    if !unchanged {
        result["ok"] = serde_json::json!(false);
        result["revisionCheck"]["message"] = serde_json::json!("The PDF changed or became unreadable during verification. Verify the current revision again.");
    }
    result
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PdfBatchMember {
    client_id: String,
    path: String,
    expected_text: Vec<String>,
    #[serde(default)]
    render: bool,
    #[serde(default)]
    text_source: VerificationTextSource,
}

/// OCR pages one publish_manifest batch may run, summed over its OCR
/// members. Each member is already capped at 50 pages; without a batch
/// bound, 100 members could OCR 5,000 pages inside one tool call.
const MANIFEST_OCR_PAGE_BUDGET: usize = 200;

pub(crate) fn pdf_manifest_batch_schema() -> Value {
    serde_json::json!({"type": "array", "minItems": 1, "maxItems": 100,
        "items": {"type": "object", "additionalProperties": false,
            "properties": {
                "clientId": {"type": "string", "description": "Unique client/account label. Include its actual document identity in expectedText."},
                "path": {"type": "string", "description": "Existing completed PDF; no two members may name the same canonical file."},
                "expectedText": {"type": "array", "minItems": 1, "items": {"type": "string"}, "description": "Required per-client checks, including identity and exact values. This checklist is recorded, not inferred from the clientId label."},
                "render": {"type": "boolean", "default": false, "description": "Require a successful page-1 render. This is not visual review or all-page coverage."},
                "textSource": {"type": "string", "enum": ["selectable", "ocr"], "default": "selectable", "description": format!("ocr checks this member's expectedText against text recognized from its rendered pixels (image-backed PDFs, up to 50 pages each; OCR members of one batch may total at most {MANIFEST_OCR_PAGE_BUDGET} pages). OCR is fallible; the member's verification.verificationScope.text records which source was checked.")}
            }, "required": ["clientId", "path", "expectedText"]}})
}

/// Host publication reached only through the Write-category pdf_export action.
/// The read-only inspect/artifact_verify delegate never dispatches this action.
pub(crate) fn publish_pdf_manifest(
    context: &OfficeToolContext,
    input: &Value,
) -> Result<Value, String> {
    let manifest = non_empty_string(input, "manifestPath")
        .ok_or("Missing 'manifestPath' for publish_manifest")?;
    let destination = context.resolve(&manifest);
    if extension_lower(&destination).as_deref() != Some("json") {
        return Err("manifestPath must name a .json manifest, not an input PDF".into());
    }
    context.check(&destination, FileOperation::Write)?;
    let batch: Vec<PdfBatchMember> = serde_json::from_value(input.get("batch").cloned().unwrap_or(Value::Null))
        .map_err(|error| format!("Invalid 'batch': expected clientId, path, expectedText and optional render and textSource per member: {error}"))?;
    if batch.is_empty() || batch.len() > 100 {
        return Err("batch must contain 1-100 PDF members".into());
    }
    let mut ids = std::collections::HashSet::new();
    let mut paths = std::collections::HashSet::new();
    let mut members = Vec::with_capacity(batch.len());
    let mut ocr_pages = 0;
    // Validate every identity, destination and the OCR budget before
    // rendering any member.
    for (index, member) in batch.into_iter().enumerate() {
        let client_id = member.client_id.trim().to_string();
        if client_id.is_empty() || !ids.insert(client_id.clone()) {
            return Err(format!(
                "batch[{index}].clientId must be non-empty and unique"
            ));
        }
        if member.expected_text.is_empty()
            || member
                .expected_text
                .iter()
                .any(|text| text.trim().is_empty())
        {
            return Err(format!(
                "batch[{index}].expectedText must contain non-empty checks"
            ));
        }
        let path = context.resolve(&member.path);
        context.check(&path, FileOperation::Read)?;
        if extension_lower(&path).as_deref() != Some("pdf") {
            return Err(format!("batch[{index}].path must name an existing PDF"));
        }
        let canonical = std::fs::canonicalize(&path)
            .map_err(|error| format!("Could not resolve batch[{index}].path: {error}"))?;
        if !paths.insert(canonical.clone()) {
            return Err(format!(
                "batch[{index}].path duplicates another canonical PDF path"
            ));
        }
        crate::storage::artifact_versions::refuse_source_overwrite(&canonical, &destination)?;
        if member.text_source == VerificationTextSource::Ocr {
            // An unreadable member counts nothing here; its own verification
            // fails it below.
            ocr_pages += std::fs::read(&canonical)
                .map_err(|error| error.to_string())
                .and_then(|bytes| crate::glass_pdf::PdfDocument::open(bytes).map_err(String::from))
                .map_or(0, |document| document.page_count());
            if ocr_pages > MANIFEST_OCR_PAGE_BUDGET {
                return Err(format!(
                    "OCR members of one publish_manifest batch may cover at most \
                     {MANIFEST_OCR_PAGE_BUDGET} pages in total; this batch reaches \
                     {ocr_pages} by batch[{index}]. Nothing was verified or written. Publish \
                     the members in smaller manifests."
                ));
            }
        }
        members.push((
            client_id,
            canonical,
            member.expected_text,
            member.render,
            member.text_source,
        ));
    }
    let mut checked = Vec::with_capacity(members.len());
    for (client_id, path, expected_text, render, text_source) in members {
        let bytes = std::fs::read(&path).map_err(|error| {
            format!(
                "Could not read {client_id}: {}",
                crate::utils::describe_read_error(&error)
            )
        })?;
        let verification = verify_pdf_snapshot_with_text_source(
            &path,
            bytes,
            &expected_text,
            render,
            None,
            1,
            text_source,
        );
        if verification["ok"] != true {
            return Ok(
                serde_json::json!({"ok": false, "published": false, "failedClientId": client_id,
                "verification": verification, "message": "No manifest was written; an existing manifest is unchanged. Fix the failed member/check and retry the complete batch."}),
            );
        }
        checked.push(serde_json::json!({"clientId": client_id, "path": path, "revision": verification["revision"], "verification": verification}));
    }
    commit_pdf_manifest(&destination, checked)
}

/// The published manifest's format. 2 spells member revisions `byte_size` /
/// `content_hash` (the snake_case GlassPDF wire, pdf-10); 1 spelled them
/// `byteSize` / `contentHash`. GlassWork only writes manifests; the version
/// tells an external reader which spelling it holds.
const PDF_MANIFEST_SCHEMA_VERSION: u32 = 2;

fn commit_pdf_manifest(destination: &Path, checked: Vec<Value>) -> Result<Value, String> {
    if checked.is_empty()
        || checked
            .iter()
            .any(|member| member["verification"]["ok"] != true)
    {
        return Err("Cannot publish a manifest with absent or failed member verification".into());
    }
    // A previous member may have changed while a later member was verified.
    // Recheck EVERY exact hash before any manifest staging/replacement.
    for member in &checked {
        let path = member["path"]
            .as_str()
            .ok_or("Verified PDF member has no path")?;
        let expected: crate::glass_pdf::PdfRevision =
            serde_json::from_value(member["revision"].clone())
                .map_err(|error| error.to_string())?;
        let current = std::fs::read(path)
            .map(|bytes| crate::glass_pdf::PdfRevision::of(&bytes))
            .map_err(|error| format!("Could not recheck {path}: {error}"))?;
        if current != expected {
            return Err(format!("PDF changed before manifest publication: {path}. No manifest was written; verify the entire batch again."));
        }
    }
    let manifest = serde_json::json!({
        "schemaVersion": PDF_MANIFEST_SCHEMA_VERSION, "kind": "verified_pdf_revisions", "verifiedAt": chrono::Utc::now().to_rfc3339(),
        "scope": "Records the supplied checks on exact PDF revisions; each member's verification.verificationScope.text names the text it checked (selectable text layer or fallible OCR of rendered pixels). Paths are not immutable; later writes invalidate their checks. Client IDs are labels, not independently inferred identities. Rendering covers page 1 only; visual correctness and hidden-content removal are not certified.",
        "memberCount": checked.len(), "members": checked,
    });
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    crate::utils::write_file_atomically(destination, &bytes)?;
    Ok(
        serde_json::json!({"ok": true, "published": true, "path": destination, "output": destination,
        "memberCount": manifest["memberCount"], "manifestRevision": crate::glass_pdf::PdfRevision::of(&bytes), "scope": manifest["scope"]}),
    )
}

/// Canonical raw form of a display-formatted numeric needle, when it has
/// one. Spreadsheet text extraction renders numeric cells as raw floats
/// ("1313963.9"), so "$1,313,963.90" or "7.50%" can never match verbatim
/// even when the workbook is correct — the number itself is compared
/// instead. Returns `None` for needles that are not a single number.
pub(crate) fn numeric_needle_form(needle: &str) -> Option<String> {
    let form = numeric_needle_value(needle)?.to_string();
    // Weak canonical probes such as "$1.00" -> "1" are too easy to satisfy
    // with an unrelated page/cell number. Their literal spelling is still
    // checked with numeric boundaries, but they receive no raw-value fallback.
    if form.chars().filter(char::is_ascii_digit).count() < 2 {
        return None;
    }
    Some(form)
}

fn numeric_needle_value(needle: &str) -> Option<f64> {
    let mut trimmed = needle.trim();
    let mut negative = false;
    // Accounting negatives: ($1,234.50)
    if trimmed.starts_with('(') && trimmed.ends_with(')') && trimmed.len() >= 2 {
        negative = true;
        trimmed = trimmed[1..trimmed.len() - 1].trim();
    }
    if let Some(stripped) = trimmed.strip_prefix('-') {
        negative = true;
        trimmed = stripped.trim_start();
    }
    let percent = trimmed.ends_with('%');
    let trimmed = trimmed.trim_end_matches('%').trim_end();
    let cleaned: String = trimmed
        .chars()
        .filter(|ch| !matches!(ch, '$' | '€' | '£' | ' ' | '\u{a0}'))
        .collect();
    // US grouping shape only: "1,313,963.90" parses, but "1,50" (bad group)
    // and "1.234,56" (decimal-comma locale) return None rather than
    // misparse to the wrong magnitude — a needle we cannot read with
    // certainty gets no numeric fallback.
    if !valid_grouped_number(&cleaned) {
        return None;
    }
    let without_commas: String = cleaned.chars().filter(|ch| *ch != ',').collect();
    let mut value: f64 = without_commas.parse().ok()?;
    if percent {
        value /= 100.0;
    }
    if negative {
        value = -value;
    }
    value.is_finite().then_some(value)
}

/// One number in US display shape: digits with optional 3-digit comma
/// groups and at most one decimal point ("1313963.9", "1,313,963.90").
fn valid_grouped_number(text: &str) -> bool {
    let mut parts = text.splitn(2, '.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if fraction.is_some_and(|frac| frac.is_empty() || !frac.chars().all(|ch| ch.is_ascii_digit())) {
        return false;
    }
    if integer.is_empty() {
        // ".5" — accept only with a valid fraction.
        return fraction.is_some();
    }
    let groups: Vec<&str> = integer.split(',').collect();
    if groups.len() == 1 {
        return groups[0].chars().all(|ch| ch.is_ascii_digit());
    }
    groups.iter().enumerate().all(|(index, group)| {
        group.chars().all(|ch| ch.is_ascii_digit())
            && if index == 0 {
                (1..=3).contains(&group.len())
            } else {
                group.len() == 3
            }
    })
}

/// True when `form` appears in `haystack` as a standalone number token —
/// "580000" must not match inside "15800000", "5800001", "580000.5", or a
/// negated "-580000" (a sign-flipped value must not satisfy a positive
/// expectation). A sentence period after the number ("worth 580000.") is a
/// boundary; a decimal continuation is not.
pub(crate) fn contains_numeric_token(haystack: &str, form: &str) -> bool {
    if form.is_empty() {
        return false;
    }
    let left_boundary = |before: &str| match before.chars().next_back() {
        None => true,
        // '-' hugging the match is a sign, '.' means we started mid-decimal.
        Some('-' | '+' | '.' | '\u{2212}') => false,
        Some(',') => !before[..before.len() - 1].ends_with(|ch: char| ch.is_ascii_digit()),
        Some(ch) => !ch.is_ascii_alphanumeric() && ch != '_',
    };
    let right_boundary = |after: &str| match after.chars().next() {
        None => true,
        // Sentence punctuation is a boundary; "580000.5" is a different number.
        Some('.') => {
            !after[1..].starts_with(|ch: char| ch.is_ascii_digit() || ch == 'e' || ch == 'E')
        }
        Some(',') => !after[1..].starts_with(|ch: char| ch.is_ascii_digit()),
        Some('-' | '+') => false,
        Some(ch) => !ch.is_ascii_alphanumeric() && ch != '_',
    };
    let mut start = 0;
    while let Some(found) = haystack[start..].find(form) {
        let begin = start + found;
        let end = begin + form.len();
        let before = &haystack[..begin];
        let after = &haystack[end..];
        let trimmed = before.trim_end();
        // A currency marker must not hide a preceding sign or accounting
        // parentheses from a raw numeric probe. Treat spaced signs the same
        // way; ambiguous bullet-like notation conservatively fails the check.
        let before = if trimmed.ends_with(['$', '\u{20ac}', '\u{a3}']) {
            trimmed[..trimmed.char_indices().next_back().unwrap().0].trim_end()
        } else if trimmed.ends_with(['-', '+', '\u{2212}', '(']) {
            trimmed
        } else {
            before
        };
        let accounting_negative = before.ends_with('(') && after.trim_start().starts_with(')');
        if !accounting_negative && left_boundary(before) && right_boundary(after) {
            return true;
        }
        // Formatted literals can start with a multibyte currency symbol.
        start = begin + form.chars().next().unwrap().len_utf8();
    }
    false
}

const NUMERIC_TOKEN_ULPS: u64 = 4;

/// Spreadsheet extraction emits a raw float as a whitespace-delimited cell.
/// A calculated cache can differ from its decimal expectation by a few
/// representable floats (47611.619999999995 versus 47611.62). Compare only
/// complete finite raw tokens, keeping the existing sign/boundary checks;
/// never round to the displayed number of decimals or accept a substring.
fn contains_near_numeric_token(haystack: &str, form: &str) -> bool {
    let Ok(expected) = form.parse::<f64>() else {
        return false;
    };
    expected.is_finite()
        && haystack.split_whitespace().any(|token| {
            // Rust's raw float display never adds an explicit positive sign.
            if token.starts_with('+') {
                return false;
            }
            token.parse::<f64>().is_ok_and(|actual| {
                actual.is_finite()
                    && actual.is_sign_negative() == expected.is_sign_negative()
                    && (actual == 0.0) == (expected == 0.0)
                    && actual.to_bits().abs_diff(expected.to_bits()) <= NUMERIC_TOKEN_ULPS
                    && contains_numeric_token(haystack, token)
            })
        })
}

/// GlassWork-authored XLSX number formats are a required artifact contract,
/// recorded in the package manifest. External workbooks without that
/// manifest remain valid and simply report that this check was not required.
fn verify_authored_number_formats(path: &Path, ext: &str) -> Value {
    if !matches!(ext, "xlsx" | "xlsm") {
        return serde_json::json!({ "required": false, "ok": true });
    }
    let manifest = match crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(path) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => return serde_json::json!({ "required": false, "ok": true }),
        Err(error) => {
            return serde_json::json!({
                "required": true,
                "ok": false,
                "error": format!("Could not read GlassWork spreadsheet manifest: {error}"),
            })
        }
    };
    let ranges = manifest.get(crate::sheet_core::format_ranges::NUMBER_FORMAT_RANGES_KEY);
    let cells = manifest.get("numberFormats");
    if ranges.is_none() && cells.is_none() {
        return serde_json::json!({ "required": false, "ok": true });
    }
    let actual = match crate::spreadsheet::read_xlsx_number_format_maps(path) {
        Ok(actual) => actual,
        Err(error) => {
            return serde_json::json!({
                "required": true,
                "ok": false,
                "error": error,
            })
        }
    };
    let mismatch = |sheet: &str, cell_ref: &str, expected: &str, observed: Option<&String>| {
        serde_json::json!({
            "sheetName": sheet,
            "cellRef": cell_ref,
            "expected": expected,
            "actual": observed,
        })
    };
    let (expected_count, mismatches, truncated) = match ranges {
        Some(ranges) => match serde_json::from_value(ranges.clone()) {
            Ok(ranges) => {
                let check =
                    crate::sheet_core::format_ranges::check_number_format_ranges(&ranges, &actual);
                let mismatches = check
                    .mismatches
                    .iter()
                    .map(|found| {
                        let mut listed = mismatch(
                            &found.sheet,
                            &found.cell_ref,
                            &found.expected,
                            found.actual.as_ref(),
                        );
                        if let Some(reason) = found.reason {
                            listed["reason"] = serde_json::json!(reason);
                        }
                        listed
                    })
                    .collect();
                (check.expected_count, mismatches, check.truncated)
            }
            Err(_) => (
                0,
                vec![serde_json::json!({"reason": "invalid numberFormatRanges manifest shape"})],
                false,
            ),
        },
        // An export made before ranges: one entry per cell.
        None => {
            let (expected, mut mismatches) = expected_number_formats(cells.unwrap_or(&Value::Null));
            for (sheet, cell_ref, expected) in &expected {
                let observed = actual.get(sheet).and_then(|formats| formats.get(cell_ref));
                if observed != Some(expected) {
                    mismatches.push(mismatch(sheet, cell_ref, expected, observed));
                }
            }
            (expected.len() as u64, mismatches, false)
        }
    };
    let mut result = serde_json::json!({
        "required": true,
        "ok": mismatches.is_empty(),
        "expectedCount": expected_count,
        "mismatchCount": mismatches.len(),
        "mismatches": mismatches,
    });
    if truncated {
        // The check stops listing at its cap: the count is a floor.
        result["mismatchesTruncated"] = serde_json::json!(true);
    }
    result
}

/// Normalize the compact sheet -> cell -> format map. The row-list branch
/// keeps artifacts exported by development builds before the compact map
/// shipped verifiable.
fn expected_number_formats(value: &Value) -> (Vec<(String, String, String)>, Vec<Value>) {
    let mut expected = Vec::new();
    let mut invalid = Vec::new();
    match value {
        Value::Object(sheets) => {
            for (sheet, cells) in sheets {
                let Some(cells) = cells.as_object() else {
                    invalid.push(serde_json::json!({
                        "reason": "invalid manifest sheet format map",
                        "sheetName": sheet,
                    }));
                    continue;
                };
                for (cell_ref, format) in cells {
                    match format.as_str() {
                        Some(format) => {
                            expected.push((sheet.clone(), cell_ref.clone(), format.to_string()))
                        }
                        None => invalid.push(serde_json::json!({
                            "reason": "invalid manifest format code",
                            "sheetName": sheet,
                            "cellRef": cell_ref,
                        })),
                    }
                }
            }
        }
        Value::Array(rows) => {
            for row in rows {
                let sheet = row
                    .get("sheet_name")
                    .or_else(|| row.get("sheetName"))
                    .and_then(Value::as_str);
                let cell_ref = row
                    .get("cell_ref")
                    .or_else(|| row.get("cellRef"))
                    .and_then(Value::as_str);
                let format = row
                    .get("number_format")
                    .or_else(|| row.get("numberFormat"))
                    .and_then(Value::as_str);
                match (sheet, cell_ref, format) {
                    (Some(sheet), Some(cell_ref), Some(format)) => {
                        expected.push((sheet.to_string(), cell_ref.to_string(), format.to_string()))
                    }
                    _ => invalid.push(serde_json::json!({
                        "reason": "invalid manifest entry",
                        "entry": row,
                    })),
                }
            }
        }
        _ => invalid.push(serde_json::json!({
            "reason": "invalid numberFormats manifest shape",
        })),
    }
    (expected, invalid)
}

/// A deck's package part counts and macro wiring, for artifact verification.
pub(crate) fn inspect_pptx_package(path: &Path) -> Result<serde_json::Value, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let names = crate::ooxml::zip_names(
        &mut zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice()))
            .map_err(|error| error.to_string())?,
    )?;
    // Macros follow the package wiring the core reads, never a file name;
    // `null` when the core cannot open the deck.
    let has_macros = crate::glass_slides::SlidesDocument::open(bytes)
        .ok()
        .map(|document| document.descriptor().has_macros);
    let count = |prefix: &str, suffix: &str| {
        names
            .iter()
            .filter(|name| name.starts_with(prefix) && name.ends_with(suffix))
            .count()
    };
    Ok(serde_json::json!({
        "partCount": names.len(),
        "slideCount": count("ppt/slides/slide", ".xml"),
        "themeCount": count("ppt/theme/theme", ".xml"),
        "masterCount": count("ppt/slideMasters/slideMaster", ".xml"),
        "layoutCount": count("ppt/slideLayouts/slideLayout", ".xml"),
        "mediaCount": names.iter().filter(|name| name.starts_with("ppt/media/")).count(),
        "chartCount": count("ppt/charts/chart", ".xml"),
        "notesCount": count("ppt/notesSlides/notesSlide", ".xml"),
        "hasMacros": has_macros,
    }))
}

fn artifact_structure(path: &Path, ext: &str) -> serde_json::Value {
    match ext {
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => inspect_workbook(path, 1)
            .map(|value| {
                serde_json::json!({
                    "sheets": value.get("sheets").cloned().unwrap_or_default(),
                    "hasMacros": value.get("hasMacros").cloned().unwrap_or_default(),
                    "integrity": value.get("integrity").cloned().unwrap_or_default(),
                })
            })
            .unwrap_or_else(|error| serde_json::json!({ "error": error })),
        "pptx" | "pptm" | "potx" => {
            inspect_pptx_package(path).unwrap_or_else(|error| serde_json::json!({ "error": error }))
        }
        // PDFs return before this, from their GlassPDF snapshot.
        _ => serde_json::json!({}),
    }
}

async fn try_render_artifact(
    path: &Path,
    output_dir: Option<&Path>,
    find_office: fn() -> Option<&'static str>,
    render_page: usize,
) -> serde_json::Value {
    // PDFs never reach this function: `verify_artifact_with_text_source`
    // verifies and renders them on its GlassPDF snapshot and returns first.
    let ext = extension_lower(path).unwrap_or_default();
    if matches!(ext.as_str(), "pptx" | "pptm" | "potx") && find_office().is_none() {
        let result = std::fs::read(path).map_err(|error| error.to_string())
            .and_then(|bytes| {
                crate::glass_slides::SlidesDocument::open(bytes).map_err(|error| error.to_string())
            })
            .and_then(|document| {
                let slide_index = render_page.saturating_sub(1);
                let rendered = document.render(slide_index).map_err(|error| error.to_string())?;
                let png = document.render_png(slide_index, 1440).map_err(|error| error.to_string())?;
                let directory = output_dir
                    .map(Path::to_path_buf)
                    .unwrap_or_else(crate::utils::tool_temp_dir);
                std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
                let output = directory.join(format!("glassslides-{}.png", uuid::Uuid::new_v4()));
                crate::utils::write_file_atomically(&output, &png)?;
                Ok(serde_json::json!({"requested": true, "status": "rendered", "backend": "glass_slides", "path": output, "pagePngPath": output, "slideIndex": slide_index, "coverage": "selected_slide_supported_objects", "nativePowerPointFidelity": "unverified", "textFit": rendered.text_fit, "warnings": rendered.warnings}))
            });
        return result.unwrap_or_else(
            |error| serde_json::json!({"requested":true,"status":"error","error":error}),
        );
    }
    if matches!(
        ext.as_str(),
        "docx" | "docm" | "pptx" | "pptm" | "potx" | "xlsx" | "xlsm"
    ) {
        let Some(binary) = find_office() else {
            return serde_json::json!({
                "requested": true,
                "status": "unavailable",
                "message": "LibreOffice/soffice is not installed; Office visual rendering was not performed."
            });
        };
        // soffice opens its input itself. run_a4409f17 lost 146 s to a macOS
        // consent prompt while soffice converted a file on the Desktop; that
        // its open of the user's folder raised the prompt is suspected, not
        // proven (probe 27). Hand it a private copy with the same name, so
        // the PDF keeps the name; the copy is removed once soffice returns.
        // Limit: relative links (linked images, OLE links, external workbook
        // references) resolve against the copy's folder, so they render
        // broken. The copy runs off the async runtime: a large file on
        // another volume is a full blocking copy.
        let stage_failed = |error: std::io::Error| {
            serde_json::json!({
                "requested": true,
                "status": "error",
                "error": format!("Could not stage the file for rendering: {error}"),
            })
        };
        let staging = match tempfile::Builder::new()
            .prefix("glasswork-office-source-")
            .tempdir()
        {
            Ok(staging) => staging,
            Err(error) => return stage_failed(error),
        };
        let staged = staging.path().join(path.file_name().unwrap_or_default());
        let (from, to) = (path.to_path_buf(), staged.clone());
        let copied = tokio::task::spawn_blocking(move || std::fs::copy(from, to))
            .await
            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
        if let Err(error) = copied {
            return stage_failed(error);
        }
        let mut result = convert_office_to_pdf(&staged, output_dir, binary).await;
        drop(staging);
        let pdf_path = result
            .get("path")
            .and_then(Value::as_str)
            .map(PathBuf::from);
        let rendered = result.get("status").and_then(|value| value.as_str()) == Some("rendered");
        if let Some(pdf_path) = pdf_path.filter(|_| rendered) {
            let out_dir = pdf_path
                .parent()
                .expect("conversion output has a directory");
            // Return the selected page and the converted PDF path so later
            // pages can be checked without reconverting the Office file.
            let page_count = inspect_pdf_summary(&pdf_path, &crate::glass_pdf::hooks_for(None))
                .ok()
                .and_then(|value| value["pageCount"].as_u64());
            result["pageCount"] = serde_json::json!(page_count);
            result["pageNumber"] = serde_json::json!(render_page);
            result["coverage"] = serde_json::json!("selected_page_only");
            match crate::glass_pdf::render_page_png_to(&pdf_path, render_page, out_dir) {
                Ok(image) => {
                    if let Some(object) = result.as_object_mut() {
                        object.insert("pagePngPath".to_string(), serde_json::json!(image.path));
                        object.insert("pagePngWidth".to_string(), serde_json::json!(image.width));
                        object.insert("pagePngHeight".to_string(), serde_json::json!(image.height));
                    }
                    // Only a preview that exists gets a hint describing it.
                    if let Some(hint) = next_page_hint(render_page, page_count) {
                        result["nextPageHint"] = serde_json::json!(hint);
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        "No page PNG for converted PDF {}: {error}",
                        pdf_path.display()
                    );
                    result["status"] = serde_json::json!("error");
                    result["error"] = serde_json::json!(format!(
                        "Could not preview requested page {render_page}: {error}"
                    ));
                }
            }
        }
        return result;
    }
    serde_json::json!({
        "requested": true,
        "status": "unsupported",
        "message": format!("No renderer configured for .{ext}.")
    })
}

/// One verify turn per page cost a model turn each (run_a4409f17 turn 12):
/// name the count and ask for the other pages in one turn. A single page
/// leaves nothing to check, and a page past the end has no preview, so
/// neither gets a hint.
fn next_page_hint(render_page: usize, page_count: Option<u64>) -> Option<String> {
    let page_count = page_count.filter(|count| *count > 1 && render_page as u64 <= *count)?;
    Some(format!(
        "This preview covers page {render_page} of {page_count}. To check other pages your edits \
         touched, send those inspect verify calls together in one turn (render:true, renderPage:N) \
         on this converted PDF path."
    ))
}

/// Shared native Office conversion. A unique output directory and throwaway
/// profile isolate concurrent conversions; callers decide whether to render a PNG.
pub(crate) async fn convert_office_to_pdf(
    path: &Path,
    output_dir: Option<&Path>,
    binary: &str,
) -> Value {
    let out_dir = output_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::utils::tool_temp_dir)
        .join(format!("glasswork-office-preview-{}", uuid::Uuid::new_v4()));
    // Keep this conversion available for later-page checks. Files with
    // identical stems in concurrent tasks must never replace its PDF.
    if let Err(error) = std::fs::create_dir_all(&out_dir) {
        return serde_json::json!({
            "requested": true,
            "status": "error",
            "error": format!("Could not create render output directory: {error}"),
        });
    }
    // A private, throwaway user profile for this one conversion.
    // Without it `soffice` joins the LibreOffice the user already has
    // open, and the conversion inherits that instance's state instead of
    // depending on the document alone: measured on macOS 15 with
    // LibreOffice 26.8, the same fixture converted to 58841 bytes with
    // the desktop app running and 58140 bytes without it, while an
    // isolated profile gave 58140 either way. It also keeps two
    // conversions off one shared profile lock.
    let profile = match tempfile::TempDir::new() {
        Ok(profile) => profile,
        Err(error) => {
            return serde_json::json!({
                "requested": true,
                "status": "error",
                "error": format!("Could not create a LibreOffice profile: {error}"),
            })
        }
    };
    let Ok(profile_url) = url::Url::from_file_path(profile.path()) else {
        return serde_json::json!({
            "requested": true,
            "status": "error",
            "error": format!(
                "LibreOffice profile path is not a file URL: {}",
                profile.path().display()
            ),
        });
    };
    let mut command = Command::new(binary);
    command
        // `-env:` settings are read before the rest of the command line
        // and have to come first.
        .arg(format!("-env:UserInstallation={profile_url}"))
        .arg("--headless")
        .arg("--nologo")
        .arg("--nodefault")
        .arg("--norestore")
        .arg("--nolockcheck")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&out_dir)
        .arg(path);
    let output = run_render_command(command).await;
    let pdf_path = out_dir
        .join(path.file_name().unwrap_or_default())
        .with_extension("pdf");
    render_command_result(output, pdf_path)
}

/// How long an external renderer may run before GlassWork gives up on it.
///
/// `soffice` is a GUI application in headless clothing: it can block for
/// good on a profile lock, a font-cache rebuild, or a dialog it never gets
/// to draw. Unbounded, that hung artifact verification with no way out.
/// Deliberately generous — a large deck legitimately takes tens of seconds,
/// and a timeout that fires early is a wrong answer, not a safe one.
const RENDER_TIMEOUT: Duration = Duration::from_secs(120);

/// Why an external renderer produced nothing.
enum RenderFailure {
    /// The process could not be started at all.
    Start(std::io::Error),
    /// It outlived `RENDER_TIMEOUT` and was killed.
    TimedOut,
}

/// Run an external renderer under `RENDER_TIMEOUT`.
///
/// `kill_on_drop` carries as much weight as the timeout: without it the
/// abandoned child outlives the dropped future and keeps holding whatever
/// it was stuck on, so the next attempt inherits the same block.
async fn run_render_command(
    mut command: tokio::process::Command,
) -> Result<std::process::Output, RenderFailure> {
    command.kill_on_drop(true);
    match tokio::time::timeout(RENDER_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(RenderFailure::Start(error)),
        Err(_) => Err(RenderFailure::TimedOut),
    }
}

fn render_command_result(
    output: Result<std::process::Output, RenderFailure>,
    expected_path: PathBuf,
) -> serde_json::Value {
    match output {
        Ok(output) if output.status.success() && expected_path.exists() => serde_json::json!({
            "requested": true,
            "status": "rendered",
            "path": expected_path.to_string_lossy(),
        }),
        Ok(output) => serde_json::json!({
            "requested": true,
            "status": "error",
            "error": if output.status.success() {
                "The renderer exited successfully but did not produce the expected PDF."
            } else {
                "The renderer exited unsuccessfully."
            },
            "exitCode": output.status.code(),
            "expectedPath": expected_path,
            "stdout": String::from_utf8_lossy(&output.stdout).trim(),
            "stderr": String::from_utf8_lossy(&output.stderr).trim(),
        }),
        Err(RenderFailure::TimedOut) => serde_json::json!({
            "requested": true,
            "status": "error",
            "timedOut": true,
            "error": format!(
                "The renderer did not finish within {}s and was terminated.",
                RENDER_TIMEOUT.as_secs()
            ),
        }),
        Err(RenderFailure::Start(error)) => serde_json::json!({
            "requested": true,
            "status": "error",
            "error": error.to_string(),
        }),
    }
}

#[cfg(test)]
mod pdf_reliability_tests {
    use super::*;

    #[test]
    fn ocr_verification_is_explicit_and_pdf_only() {
        let parsed = parse_artifact_verify_input(&serde_json::json!({"path":"flyer.pdf", "textSource":"ocr", "expectedText":["SUMMER FLYER"], "render":true})).unwrap();
        assert_eq!(parsed.text_source, VerificationTextSource::Ocr);
        assert_eq!(
            parse_artifact_verify_input(&serde_json::json!({"path":"flyer.pdf"}))
                .unwrap()
                .text_source,
            VerificationTextSource::Selectable
        );
        for input in [
            serde_json::json!({"path":"x.docx", "textSource":"ocr"}),
            serde_json::json!({"path":"x.pdf", "textSource":"auto"}),
        ] {
            assert!(parse_artifact_verify_input(&input)
                .unwrap_err()
                .contains("textSource"));
        }
    }

    #[test]
    fn blank_probes_are_refused_and_never_found() {
        for blank in ["", " ", "\n\t"] {
            let error = parse_artifact_verify_input(
                &serde_json::json!({"path":"flyer.pdf", "expectedText":["SUMMER FLYER", blank]}),
            )
            .unwrap_err();
            assert!(error.contains("'expectedText'[1] is blank"), "{error}");
            let error = parse_artifact_verify_input(
                &serde_json::json!({"path":"flyer.pdf", "expectedText":blank}),
            )
            .unwrap_err();
            assert!(error.contains("'expectedText' is blank"), "{error}");
        }
        let checks = expected_text_checks("", &["".into(), " ".into(), "\n".into()]);
        assert!(
            checks.iter().all(|check| check["found"] == false),
            "{checks:?}"
        );
    }

    #[test]
    fn ocr_checks_ignore_the_hosts_page_markers() {
        let cleaned = strip_ocr_page_markers("[page 1]\nSUMMER FLYER\n\n[page 2]\nTENNIS CLINIC");
        let checks = expected_text_checks(
            &cleaned,
            &[
                "1".into(),
                "page 1".into(),
                "2".into(),
                "SUMMER FLYER".into(),
                "TENNIS CLINIC".into(),
            ],
        );
        assert_eq!(
            checks
                .iter()
                .map(|check| check["found"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            vec![false, false, false, true, true]
        );
        // Only a whole marker line is the host's; a reference in prose stays.
        assert_eq!(
            strip_ocr_page_markers("See [page 2] above"),
            "See [page 2] above"
        );
    }

    #[test]
    fn prose_checks_ignore_layout_whitespace_but_preserve_content() {
        let checks = expected_text_checks(
            "Sample\nPlayer   2026 — 12 players",
            &[
                "Sample Player 2026".into(),
                "Sample Player 2025".into(),
                "sample Player".into(),
                "1".into(),
                "12".into(),
            ],
        );
        assert_eq!(
            checks
                .iter()
                .map(|check| check["found"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            vec![true, false, false, false, true]
        );
    }

    #[test]
    fn pdf_note_text_requires_annotation_evidence_not_page_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("annotated.pdf");
        let bytes = include_bytes!("../../fixtures/pdf/generated/linked-annotated.pdf");
        std::fs::write(&path, bytes).unwrap();
        match crate::glass_pdf::PdfDocument::open(bytes.to_vec()) {
            Ok(document) => assert_eq!(document.page_count(), 2),
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping annotation verification guidance test: {error}");
                return;
            }
            Err(error) => panic!("{error}"),
        }
        let result = verify_pdf_snapshot(
            &path,
            bytes.to_vec(),
            &["Retained review note".into()],
            false,
            None,
        );
        assert_eq!(result["ok"], false);
        assert_eq!(result["expectedText"][0]["found"], false);
        let hint = result["textCheckHint"].as_str().unwrap();
        let schema = artifact_verify_parameters_schema();
        let description = schema["properties"]["expectedText"]["description"]
            .as_str()
            .unwrap();
        for guidance in [hint, description] {
            for required in [
                "page text",
                "form field values",
                "Checkbox and radio states",
                "annotation contents",
                "open_pdf",
                "query:{kind:'forms'}",
                "query:{kind:'annotations',page:1}",
            ] {
                assert!(
                    guidance.contains(required),
                    "missing {required}: {guidance}"
                );
            }
        }
        assert!(hint.contains("For text actually drawn into images"));
        assert!(hint.contains("textSource:'ocr'"));
    }

    /// A string the page text lacks is found in a text or choice field's
    /// value, which the check names; a checkbox or radio state is not text.
    #[test]
    fn pdf_expected_text_matches_text_and_choice_field_values_and_names_the_field() {
        let dir = tempfile::tempdir().unwrap();
        let verify = |name: &str, bytes: &[u8], expected: &[&str]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let expected: Vec<String> = expected.iter().map(|text| text.to_string()).collect();
            verify_pdf_snapshot(&path, bytes.to_vec(), &expected, false, None)
        };
        let filled = include_bytes!("../../fixtures/pdf/generated/filled-form.pdf");
        match crate::glass_pdf::PdfDocument::open(filled.to_vec()) {
            Ok(_) => {}
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping form-value verification test: {error}");
                return;
            }
            Err(error) => panic!("{error}"),
        }
        let result = verify("filled.pdf", filled, &["Fixture Person", "Form fixture"]);
        let checks = &result["expectedText"];
        assert_eq!(checks[0]["found"], true, "{result:#}");
        assert_eq!(checks[0]["foundIn"], "form_field", "{result:#}");
        assert_eq!(checks[0]["field"], "Name", "{result:#}");
        assert_eq!(checks[1]["found"], true, "{result:#}");
        assert!(checks[1].get("foundIn").is_none(), "{result:#}");
        assert_eq!(result["ok"], true, "{result:#}");
        assert!(result.get("textCheckHint").is_none(), "{result:#}");

        let choices = include_bytes!("../../fixtures/pdf/generated/choice-form.pdf");
        let result = verify("choices.pdf", choices, &["Red", "Medium", "false"]);
        let checks = &result["expectedText"];
        for (index, field) in [(0, "Color"), (1, "Size")] {
            assert_eq!(checks[index]["found"], true, "{result:#}");
            assert_eq!(checks[index]["foundIn"], "form_field", "{result:#}");
            assert_eq!(checks[index]["field"], field, "{result:#}");
        }
        assert_eq!(checks[2]["found"], false, "{result:#}");
        assert_eq!(result["ok"], false, "{result:#}");
        assert!(result["textCheckHint"].is_string(), "{result:#}");
    }

    #[test]
    fn ocr_verifies_pixels_and_keeps_revision_scope() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("text.pdf");
        crate::document_extract::create_text_pdf(&source, "SUMMER FLYER", "TENNIS CLINIC").unwrap();
        let source_document =
            match crate::glass_pdf::PdfDocument::open(std::fs::read(&source).unwrap()) {
                Ok(document) => document,
                Err(error) if error.is_backend_unavailable() => {
                    eprintln!("Skipping OCR pixel test: {error}");
                    return;
                }
                Err(error) => panic!("{error}"),
            };
        let png = source_document.render_page(1, 1800).unwrap();
        use base64::Engine as _;
        let html = format!(
            "<html><body><img style='width:600px' src='data:image/png;base64,{}'></body></html>",
            base64::engine::general_purpose::STANDARD.encode(png)
        );
        let bytes = match crate::headless::print_to_pdf(html) {
            Ok(bytes) => bytes,
            Err(crate::headless::HeadlessError::Unavailable(status)) => {
                crate::headless::test_support::skip_without_chromium(
                    "ocr_verifies_pixels_and_keeps_revision_scope",
                    &status.detail(),
                );
                return;
            }
            Err(error) => panic!("{error}"),
        };
        let path = dir.path().join("pixels.pdf");
        std::fs::write(&path, &bytes).unwrap();
        let expected = vec!["SUMMER FLYER".into()];
        let selectable = verify_pdf_snapshot(&path, bytes.clone(), &expected, false, None);
        assert_eq!(selectable["ok"], false);
        assert!(selectable["textCheckHint"]
            .as_str()
            .unwrap()
            .contains("textSource:'ocr'"));
        let ocr = verify_pdf_snapshot_with_text_source(
            &path,
            bytes.clone(),
            &expected,
            true,
            Some(dir.path()),
            1,
            VerificationTextSource::Ocr,
        );
        if ocr["ocr"]["ok"] == false {
            // Only a platform with no OCR backend at all may take this
            // branch, and it must still fail verification honestly. Any
            // other OCR error is a bug in the path under test.
            let error = ocr["ocr"]["error"].as_str().unwrap_or_default();
            assert!(
                crate::document_extract::ocr_backend_unavailable(error),
                "OCR failed where a backend exists: {ocr}"
            );
            assert_eq!(ocr["ok"], false);
            // "Skipping" is the word CI's PDF gate greps for: a runner that
            // lost its OCR backend fails the gate instead of passing it.
            eprintln!(
                "Skipping OCR pixel checks: backend absent on this platform; \
                 checked the honest failure only: {error}"
            );
            return;
        }
        assert_eq!(ocr["ok"], true, "{ocr}");
        // The one-page OCR text carries the host's "[page 1]" marker until
        // verification strips it; the marker must never satisfy a probe.
        let marker = verify_pdf_snapshot_with_text_source(
            &path,
            bytes,
            &["1".into()],
            false,
            None,
            1,
            VerificationTextSource::Ocr,
        );
        assert_eq!(marker["expectedText"][0]["found"], false, "{marker}");
        assert_eq!(marker["ok"], false);
        // publish_manifest verifies the same image-backed member only when
        // the member asks for OCR.
        let member = serde_json::json!({"clientId":"flyer","path":"pixels.pdf","expectedText":["SUMMER FLYER"]});
        let mut ocr_member = member.clone();
        ocr_member["textSource"] = serde_json::json!("ocr");
        let context = batch_context(dir.path());
        let selectable_batch = publish_pdf_manifest(
            &context,
            &serde_json::json!({"manifestPath":"manifest.json", "batch":[member]}),
        )
        .unwrap();
        assert_eq!(selectable_batch["published"], false, "{selectable_batch}");
        let ocr_batch = publish_pdf_manifest(
            &context,
            &serde_json::json!({"manifestPath":"manifest.json", "batch":[ocr_member]}),
        )
        .unwrap();
        assert_eq!(ocr_batch["published"], true, "{ocr_batch}");
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(
            manifest["members"][0]["verification"]["verificationScope"]["text"],
            "ocr_rendered_pixels_all_pages"
        );
        assert_eq!(ocr["selectableTextAvailable"], false);
        assert_eq!(
            ocr["verificationScope"]["text"],
            "ocr_rendered_pixels_all_pages"
        );
        assert_eq!(ocr["verificationScope"]["visualCorrectness"], "not_checked");
        assert_eq!(ocr["render"]["status"], "rendered");
        assert!(ocr["ocr"]["backend"].is_string());
    }

    fn batch_context(dir: &Path) -> OfficeToolContext {
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(dir.to_path_buf());
        OfficeToolContext::new(
            Arc::new(Mutex::new(sandbox)),
            Some(dir.to_string_lossy().into_owned()),
        )
    }

    #[test]
    fn batch_rejects_duplicate_ids_paths_and_manifest_input_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.pdf"), b"fixture").unwrap();
        std::fs::write(dir.path().join("b.pdf"), b"fixture").unwrap();
        let context = batch_context(dir.path());
        for (second_id, second_path, message) in
            [("one", "b.pdf", "clientId"), ("two", "a.pdf", "canonical")]
        {
            let error = publish_pdf_manifest(
                &context,
                &serde_json::json!({"manifestPath":"manifest.json", "batch":[
                    {"clientId":"one","path":"a.pdf","expectedText":["A"]},
                    {"clientId":second_id,"path":second_path,"expectedText":["B"]}
                ]}),
            )
            .unwrap_err();
            assert!(error.contains(message), "{error}");
        }
        let error = publish_pdf_manifest(&context, &serde_json::json!({"manifestPath":"a.pdf", "batch":[{"clientId":"one","path":"a.pdf","expectedText":["A"]}]})).unwrap_err();
        assert!(error.contains("not an input PDF"), "{error}");
        assert_eq!(std::fs::read(dir.path().join("a.pdf")).unwrap(), b"fixture");
        assert!(!dir.path().join("manifest.json").exists());
    }

    #[test]
    fn failed_pdf_member_leaves_prior_manifest_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("manifest.json");
        std::fs::write(&manifest, b"previous verified batch").unwrap();
        std::fs::write(dir.path().join("bad.pdf"), b"not a PDF").unwrap();
        let result = publish_pdf_manifest(&batch_context(dir.path()), &serde_json::json!({
            "manifestPath":"manifest.json", "batch":[{"clientId":"one","path":"bad.pdf","expectedText":["A"],"render":true}]
        })).unwrap();
        assert_eq!(result["ok"], false);
        assert_eq!(result["published"], false);
        assert_eq!(std::fs::read(manifest).unwrap(), b"previous verified batch");
    }

    #[test]
    fn later_member_verification_cannot_hide_an_earlier_member_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        let manifest = dir.path().join("manifest.json");
        std::fs::write(&path, b"changed").unwrap();
        std::fs::write(&manifest, b"prior manifest").unwrap();
        let checked = vec![serde_json::json!({"clientId":"one", "path":path,
            "revision":crate::glass_pdf::PdfRevision::of(b"earlier"), "verification":{"ok":true}})];
        assert!(commit_pdf_manifest(&manifest, checked)
            .unwrap_err()
            .contains("changed before"));
        assert_eq!(std::fs::read(manifest).unwrap(), b"prior manifest");
    }

    /// A schema-1 manifest, published before the snake_case wire (pdf-10),
    /// spells its revisions `byteSize`/`contentHash`; `fixtures/pdf_manifest`
    /// holds one whose member is a committed corpus file. GlassWork never
    /// reads a manifest back — members come from fresh verification — so this
    /// covers an external or older member revision handed to the publication
    /// recheck: it reads as the member's exact revision, and a changed member
    /// is still refused rather than let through by a dropped guard.
    #[test]
    fn a_legacy_camel_case_manifest_still_republishes_and_verifies() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let legacy: Value = serde_json::from_slice(
            &std::fs::read(root.join("fixtures/pdf_manifest/legacy-camel-case.json")).unwrap(),
        )
        .unwrap();
        let member = &legacy["members"][0];
        assert!(member["revision"].get("contentHash").is_some(), "{member}");
        let recorded: crate::glass_pdf::PdfRevision =
            serde_json::from_value(member["revision"].clone()).unwrap();
        let bytes = std::fs::read(root.join(member["path"].as_str().unwrap())).unwrap();
        assert_eq!(recorded, crate::glass_pdf::PdfRevision::of(&bytes));

        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("linked.pdf");
        std::fs::write(&copy, &bytes).unwrap();
        let mut republished = member.clone();
        republished["path"] = serde_json::json!(copy);
        let destination = dir.path().join("manifest.json");
        let result = commit_pdf_manifest(&destination, vec![republished.clone()]).unwrap();
        assert_eq!(result["published"], true, "{result}");

        let expected: Vec<String> = member["verification"]["expectedText"]
            .as_array()
            .unwrap()
            .iter()
            .map(|check| check["text"].as_str().unwrap().to_string())
            .collect();
        let verification = verify_pdf_snapshot(&copy, bytes.clone(), &expected, false, None);
        if verification["extraction"]["ok"] == false
            && crate::document_extract::pdfium_unavailable(
                verification["extraction"]["error"]
                    .as_str()
                    .unwrap_or_default(),
            )
        {
            eprintln!("Skipping the legacy manifest verify: PDFium unavailable: {verification}");
        } else {
            assert_eq!(verification["ok"], true, "{verification}");
            let verified: crate::glass_pdf::PdfRevision =
                serde_json::from_value(verification["revision"].clone()).unwrap();
            assert_eq!(verified, recorded);
        }

        std::fs::write(&copy, b"changed after publication").unwrap();
        assert!(commit_pdf_manifest(&destination, vec![republished])
            .unwrap_err()
            .contains("changed before"));
    }

    #[test]
    fn batch_publishes_only_hash_bound_checked_members() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [("a.pdf", "Account A 25"), ("b.pdf", "Account B -7")] {
            crate::document_extract::create_text_pdf(&dir.path().join(name), "Fixture", text)
                .unwrap();
        }
        if let Err(error) =
            crate::glass_pdf::PdfDocument::open(std::fs::read(dir.path().join("a.pdf")).unwrap())
        {
            if error.is_backend_unavailable() {
                eprintln!("Skipping PDF batch: {error}");
                return;
            }
            panic!("{error}");
        }
        let result = publish_pdf_manifest(
            &batch_context(dir.path()),
            &serde_json::json!({"manifestPath":"final/manifest.json", "batch":[
                {"clientId":"one","path":"a.pdf","expectedText":["Account A","25"]},
                {"clientId":"two","path":"b.pdf","expectedText":["Account B","-7"]}
            ]}),
        )
        .unwrap();
        assert_eq!(result["published"], true, "{result}");
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("final/manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["memberCount"], 2);
        // Version 2 is the snake_case revision spelling; 1 was camelCase.
        assert_eq!(manifest["schemaVersion"], 2);
        for member in manifest["members"].as_array().unwrap() {
            assert_eq!(member["verification"]["ok"], true);
            assert!(member["revision"].get("content_hash").is_some(), "{member}");
            let bytes = std::fs::read(member["path"].as_str().unwrap()).unwrap();
            assert_eq!(
                member["revision"],
                serde_json::json!(crate::glass_pdf::PdfRevision::of(&bytes))
            );
        }
    }

    /// Five 41-page OCR members (205 pages) exceed the batch budget. The
    /// refusal comes before any member is verified: the first member's
    /// probe is absent, so a batch that verified first would report that
    /// member failing instead.
    #[test]
    fn manifest_refuses_an_ocr_batch_over_its_page_budget_before_verifying() {
        let dir = tempfile::tempdir().unwrap();
        let pages = MANIFEST_OCR_PAGE_BUDGET / 5 + 1;
        let body = "x\n".repeat(pages * 42);
        let mut batch = Vec::new();
        for index in 0..5 {
            let name = format!("m{index}.pdf");
            crate::document_extract::create_text_pdf(&dir.path().join(&name), "Fixture", &body)
                .unwrap();
            batch.push(
                serde_json::json!({"clientId": format!("c{index}"), "path": name,
                "expectedText": ["NOT IN THIS PDF"], "textSource": "ocr"}),
            );
        }
        let Some(document) = crate::glass_pdf::pdfium_or_skip(
            crate::glass_pdf::PdfDocument::open(std::fs::read(dir.path().join("m0.pdf")).unwrap()),
            "OCR batch budget",
        ) else {
            return;
        };
        assert_eq!(document.page_count(), pages);
        let error = publish_pdf_manifest(
            &batch_context(dir.path()),
            &serde_json::json!({"manifestPath":"manifest.json", "batch": batch}),
        )
        .unwrap_err();
        assert!(
            error.contains(&format!("at most {MANIFEST_OCR_PAGE_BUDGET} pages")),
            "{error}"
        );
        assert!(error.contains("batch[4]"), "{error}");
        assert!(!dir.path().join("manifest.json").exists());
    }

    /// A member's textSource reaches its verifier on every platform. The
    /// pixel test proves an OCR member publishes, but only where an OCR
    /// backend exists, which CI's Linux PDF gate lacks. The member's
    /// selectable text would pass, so a batch that dropped textSource
    /// would publish a selectable-scoped check.
    #[test]
    fn manifest_member_text_source_reaches_its_verifier() {
        let dir = tempfile::tempdir().unwrap();
        crate::document_extract::create_text_pdf(&dir.path().join("a.pdf"), "Account A", "25")
            .unwrap();
        let result = publish_pdf_manifest(
            &batch_context(dir.path()),
            &serde_json::json!({"manifestPath":"manifest.json", "batch":[{"clientId":"A",
                "path":"a.pdf", "expectedText":["Account A"], "textSource":"ocr"}]}),
        )
        .unwrap();
        let verification = if result["published"] == true {
            let manifest: Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("manifest.json")).unwrap())
                    .unwrap();
            manifest["members"][0]["verification"].clone()
        } else {
            result["verification"].clone()
        };
        assert_eq!(
            verification["verificationScope"]["text"], "ocr_rendered_pixels_all_pages",
            "{result}"
        );
        assert!(verification["ocr"].is_object(), "{result}");
    }

    #[test]
    fn numeric_expectations_use_boundaries_before_prose_substring_matching() {
        for (needle, text, found) in [
            ("-1", "position -104", false),
            ("-1", "position -1", true),
            ("\u{2212}1", "position \u{2212}104", false),
            ("\u{2212}1", "position \u{2212}1", true),
            ("1", "position -1", false),
            ("1", "position \u{2212}1", false),
            ("1", "position 1.", true),
            ("1", "position 1,000", false),
            ("000", "position 1,000", false),
            ("1,000", "position 1,000.5", false),
            ("1,000", "position 1,000;", true),
            ("1.2", "position 1.25", false),
            ("1.2", "position 1.2.", true),
            ("1", "position 1e3", false),
            ("-1", "position 2e-1", false),
            ("3", "position 1e+3", false),
            ("1e3", "position 1e30", false),
            ("1e\u{2212}3", "position 1e\u{2212}30", false),
            ("1e\u{2212}3", "position 1e\u{2212}3", true),
            ("1e3", "position 1e3, done", true),
            ("-1.2e-3", "position -1.2e-3", true),
            ("1", "account A1", false),
            ("$1,313.90", "amount -$1,313.90", false),
            ("$1,313.90", "amount ($1,313.90)", false),
            ("$1,313.90", "amount $1,313.900", false),
            ("$1,313.90", "amount $1,313.90", true),
            ("$1,313.90", "raw value 1313.9", true),
            ("-$1,313.90", "amount -$1,313.90", true),
            ("($1,313.90)", "amount ($1,313.90)", true),
            ("($1,313.90)", "amount $1,313.90", false),
            ("1313.9", "amount -$1313.9", false),
            ("1313.9", "amount ($1313.9)", false),
            ("$1.00", "amount -$1.00", false),
            ("$1.00", "amount ($1.00)", false),
            ("$1.00", "amount $1.00", true),
            ("$1.00", "raw value 1", false),
            ("\u{a3}1.00", "amount -\u{a3}1.00", false),
            (
                "\u{20ac}25.00",
                "amount -\u{20ac}25.00; \u{20ac}25.00",
                true,
            ),
            ("position", "the positions table", true),
        ] {
            let checks = expected_text_checks(text, &[needle.to_string()]);
            assert_eq!(
                checks[0]["found"], found,
                "needle={needle:?}, text={text:?}"
            );
        }
    }

    #[test]
    fn numeric_float_tolerance_requires_complete_finite_signed_tokens() {
        for (raw, expected, found) in [
            ("cell | 47611.619999999995 | next", "47611.62", true),
            ("cell | -47611.619999999995 | next", "-47611.62", true),
            ("cell | -47611.619999999995 | next", "47611.62", false),
            ("cell | +47611.619999999995 | next", "47611.62", false),
            ("cell | - $ 47611.619999999995 | next", "47611.62", false),
            ("cell | ( 47611.619999999995 ) | next", "47611.62", false),
            ("cell | x47611.619999999995 | next", "47611.62", false),
            ("cell | 147611.619999999995 | next", "47611.62", false),
            ("cell | 47611.629999999995 | next", "47611.62", false),
            ("cell | NaN | next", "47611.62", false),
            ("cell | inf | next", "47611.62", false),
            ("cell | -0 | next", "0", false),
            ("cell | 0 | next", "-0", false),
            ("cell | 0 | next", "0", true),
            ("cell | 0 | next", "1e-323", false),
            ("cell | 1e-323 | next", "0", false),
        ] {
            assert_eq!(
                contains_near_numeric_token(raw, expected),
                found,
                "{raw:?}, {expected:?}"
            );
        }
        let value = 47611.62_f64;
        assert!(contains_near_numeric_token(
            &f64::from_bits(value.to_bits() + NUMERIC_TOKEN_ULPS).to_string(),
            "47611.62"
        ));
        assert!(!contains_near_numeric_token(
            &f64::from_bits(value.to_bits() + NUMERIC_TOKEN_ULPS + 1).to_string(),
            "47611.62"
        ));
    }

    #[test]
    fn malformed_pdf_cannot_pass_with_no_expected_strings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("malformed.pdf");
        let bytes = b"\x01\x01<< /Type /Page >>";
        std::fs::write(&path, bytes).unwrap();
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact(&path, &[], false, None))
            .unwrap();
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["package"]["ok"], false);
        assert_eq!(result["extraction"]["ok"], false);
        assert_eq!(result["guidance"], VERIFY_FAILED_GUIDANCE);
        assert_eq!(
            result["revision"],
            serde_json::json!(crate::glass_pdf::PdfRevision::of(bytes))
        );
    }

    /// Agent-side rasters share GlassPDF's pixel budget, each with a remedy
    /// its caller can act on: a page 20 times taller than wide is refused
    /// before PDFium allocates it by the `document_extract` render that OCR
    /// and Office-conversion previews share (1400 px), and by
    /// artifact_verify's PDF preview (1224 px). A Letter page still renders.
    #[test]
    fn agent_renders_refuse_a_tall_page_and_name_a_remedy_the_model_can_follow() {
        use crate::glass_pdf::{assemble_pdf, stream, RENDER_BUDGET_REFUSAL};
        let dir = tempfile::tempdir().unwrap();
        let tall = dir.path().join("tall.pdf");
        std::fs::write(
            &tall,
            assemble_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 2000] /Contents 4 0 R >>"
                    .to_string(),
                stream("0 0 1 rg 10 10 50 50 re f"),
            ]),
        )
        .unwrap();
        if let Err(error) = crate::glass_pdf::PdfDocument::open(std::fs::read(&tall).unwrap()) {
            if error.is_backend_unavailable() {
                eprintln!("Skipping agent render budget: {error}");
                return;
            }
            panic!("{error}");
        }
        let refused = |error: &str, width: &str| {
            assert!(error.starts_with(RENDER_BUDGET_REFUSAL), "{error}");
            assert!(error.contains(&format!("{width} px wide")), "{error}");
            assert!(!error.contains("narrower"), "{error}");
            assert!(error.ends_with("Nothing was rendered."), "{error}");
        };
        let out = dir.path().join("renders");
        let error = crate::glass_pdf::render_page_png_to(&tall, 1, &out).unwrap_err();
        assert_eq!(error.kind, crate::glass_pdf::PdfErrorKind::LimitExceeded);
        refused(&error.message, "1400");
        assert!(!out.exists(), "a refused render makes nothing");

        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact(&tall, &[], true, Some(&out)))
            .unwrap();
        assert_eq!(result["render"]["status"], "error", "{result}");
        refused(result["render"]["error"].as_str().unwrap(), "1224");
        assert_eq!(result["ok"], false, "{result}");

        let letter = dir.path().join("letter.pdf");
        crate::document_extract::create_text_pdf(&letter, "Letter", "Fits the budget").unwrap();
        let image = crate::glass_pdf::render_page_png_to(&letter, 1, &out).unwrap();
        assert_eq!(image.width, 1400);
        assert_eq!(image.page_number, 1);
        assert_eq!(image.path, out.join("glasswork_letter_page_1.png"));
        let written = std::fs::read(&image.path).unwrap();
        assert_eq!(&written[..8], b"\x89PNG\r\n\x1a\n");
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact(&letter, &[], true, Some(&out)))
            .unwrap();
        assert_eq!(result["render"]["status"], "rendered", "{result}");
    }

    #[test]
    fn requested_render_must_succeed() {
        for status in ["error", "unavailable", "unsupported", "not_run"] {
            assert!(
                !render_check_passed(&serde_json::json!({"requested": true, "status": status})),
                "{status}"
            );
        }
        assert!(render_check_passed(
            &serde_json::json!({"requested": false})
        ));
        assert!(render_check_passed(
            &serde_json::json!({"requested": true, "status": "rendered"})
        ));
    }

    fn no_office() -> Option<&'static str> {
        None
    }

    #[test]
    fn render_page_validation_does_not_silently_preview_the_wrong_page() {
        for input in [
            serde_json::json!({"path":"memo.docx","renderPage":2}),
            serde_json::json!({"path":"memo.docx","render":true,"renderPage":0}),
            serde_json::json!({"path":"memo.docx","render":true,"renderPage":1.5}),
        ] {
            assert!(parse_artifact_verify_input(&input)
                .unwrap_err()
                .contains("renderPage"));
        }
        let parsed = parse_artifact_verify_input(&serde_json::json!({
            "path":"memo.docx","render":true,"renderPage":4
        }))
        .unwrap();
        assert_eq!(parsed.render_page, 4);
    }

    #[test]
    fn verification_can_preview_later_pages_and_rejects_out_of_range_pages() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/long.pdf");
        let bytes = std::fs::read(&path).unwrap();
        if let Err(error) = crate::glass_pdf::PdfDocument::open(bytes.clone()) {
            eprintln!("PDFium unavailable: {error}");
            return;
        }
        let output = tempfile::tempdir().unwrap();
        let later = verify_pdf_snapshot_with_page(
            &path,
            bytes.clone(),
            &[],
            true,
            Some(output.path()),
            120,
        );
        assert_eq!(later["ok"], true, "{later}");
        assert_eq!(later["render"]["pageNumber"], 120);
        assert_eq!(later["render"]["pageCount"], 120);
        assert_eq!(later["render"]["coverage"], "selected_page_only");
        assert_eq!(artifact_render_images(&later).unwrap().len(), 1);
        let missing =
            verify_pdf_snapshot_with_page(&path, bytes, &[], true, Some(output.path()), 121);
        assert_eq!(missing["ok"], false);
        assert_eq!(missing["render"]["status"], "error");
    }

    /// The stub LibreOffice for the test below. `find_office` is a plain
    /// `fn` pointer and cannot capture a temporary path, so the test hands
    /// it over here.
    static STUB_OFFICE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    fn stub_office() -> Option<&'static str> {
        STUB_OFFICE.get().map(String::as_str)
    }

    /// The same trick for the stub that never returns.
    static STALLED_OFFICE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    fn stalled_office() -> Option<&'static str> {
        STALLED_OFFICE.get().map(String::as_str)
    }

    #[test]
    fn next_page_hint_names_the_count_and_skips_single_pages() {
        assert_eq!(next_page_hint(1, Some(1)), None);
        assert_eq!(next_page_hint(1, None), None);
        let hint = next_page_hint(2, Some(3)).unwrap();
        assert!(hint.contains("page 2 of 3"), "{hint}");
        assert!(hint.contains("in one turn"), "{hint}");
        // A page past the end has no preview to describe.
        assert_eq!(next_page_hint(5, Some(3)), None);
    }

    /// The other half of the probe: a found binary has to be RUN, by the
    /// absolute path the probe returned. Every other test here passes
    /// `no_office`, so without this one nothing catches a probe that
    /// returns a path no `Command` can execute — the exact regression risk
    /// in resolving LibreOffice inside an app bundle rather than on PATH.
    ///
    /// The stub stands in a bundle-shaped directory (spaces in the path
    /// included) and honours LibreOffice's contract: `--headless
    /// --convert-to pdf --outdir <dir> <file>` leaves `<dir>/<stem>.pdf`.
    /// It cannot prove real LibreOffice's fidelity; it proves the plumbing.
    #[test]
    fn render_executes_the_found_office_binary_by_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir
            .path()
            .join("My Applications/LibreOffice.app/Contents/MacOS");
        std::fs::create_dir_all(&bundle).unwrap();
        let binary = bundle.join("soffice");
        let source_pdf =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/long.pdf");
        let argv_log = dir.path().join("argv");
        // Records the argv it was handed, then honours LibreOffice's
        // contract by finding `--outdir` rather than trusting a position,
        // so the recorded argv is the only thing asserting the flags.
        std::fs::write(
            &binary,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$@\" >{argv}\n\
                 outdir=; input=\n\
                 while [ $# -gt 0 ]; do\n\
                 case \"$1\" in --outdir) outdir=$2; shift 2 ;; -*) shift ;; *) input=$1; shift ;; esac\n\
                 done\n\
                 [ -n \"$outdir\" ] || exit 64\n\
                 stem=${{input##*/}}; cp {source} \"$outdir/${{stem%.*}}.pdf\"\n",
                argv = argv_log.display(),
                source = source_pdf.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        STUB_OFFICE
            .set(binary.to_str().unwrap().to_string())
            .unwrap();

        // LibreOffice replaces only the file extension; dates and other
        // dots in the stem must survive (the monthly-report regression).
        let docx = dir.path().join("2026.09 - Monthly Report.docx");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx"),
            &docx,
        )
        .unwrap();
        let output_dir = dir.path().join("out");
        std::fs::create_dir_all(&output_dir).unwrap();
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact_with_office(
                &docx,
                &["Bulleted alpha".to_string()],
                true,
                Some(&output_dir),
                stub_office,
            ))
            .unwrap();

        let first_pdf = PathBuf::from(result["render"]["path"].as_str().unwrap());
        assert!(first_pdf.is_file());
        assert_eq!(
            first_pdf.file_name().unwrap(),
            "2026.09 - Monthly Report.pdf"
        );
        assert!(first_pdf.starts_with(&output_dir));
        assert_ne!(first_pdf.parent().unwrap(), output_dir);
        // Previewing a page of the converted PDF needs PDFium. Without the
        // library (the plain CI suite) the requested preview must fail the
        // verify, and the conversion and argv below are still checked; the
        // PDFium-enabled CI gate runs the page checks in full.
        let last_pdf = match result["render"]["error"].as_str() {
            Some(error) if crate::document_extract::pdfium_unavailable(error) => {
                eprintln!("Skipping page previews: {error}");
                assert_eq!(result["render"]["status"], "error", "{result}");
                assert_eq!(result["ok"], false, "{result}");
                first_pdf.clone()
            }
            _ => {
                assert_eq!(result["render"]["status"], "rendered", "{result}");
                assert_eq!(result["ok"], true, "{result}");
                assert!(result.get("guidance").is_none(), "{result}");
                let later = tokio::runtime::Runtime::new()
                    .unwrap()
                    .block_on(verify_artifact_with_render_page(
                        &docx,
                        &[],
                        true,
                        Some(&output_dir),
                        stub_office,
                        4,
                    ))
                    .unwrap();
                assert_eq!(later["ok"], true, "{later}");
                assert_eq!(later["render"]["pageNumber"], 4);
                assert_eq!(later["render"]["pageCount"], 120);
                assert!(
                    later["render"]["nextPageHint"]
                        .as_str()
                        .unwrap()
                        .contains("page 4 of 120"),
                    "{later}"
                );
                assert!(artifact_render_images(&later).is_some());
                let later_pdf = PathBuf::from(later["render"]["path"].as_str().unwrap());
                assert_ne!(first_pdf, later_pdf);
                assert!(
                    first_pdf.is_file(),
                    "later conversion replaced the first PDF"
                );
                assert_eq!(
                    Path::new(later["render"]["pagePngPath"].as_str().unwrap()).parent(),
                    later_pdf.parent()
                );
                later_pdf
            }
        };

        // ARGV LOCK. The private profile and the quiet flags are the whole
        // of change 2, and nothing else in the suite would notice if they
        // stopped being passed, so the exact command line is asserted here.
        let argv: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let profile = argv[0]
            .strip_prefix("-env:UserInstallation=file://")
            .unwrap_or_else(|| panic!("first argument is not a private profile: {argv:?}"));
        assert!(
            !profile.is_empty(),
            "the profile URL names no directory: {argv:?}"
        );
        let (input, flags) = argv[1..].split_last().unwrap();
        assert_eq!(
            flags,
            [
                "--headless",
                "--nologo",
                "--nodefault",
                "--norestore",
                "--nolockcheck",
                "--convert-to",
                "pdf",
                "--outdir",
                &last_pdf.parent().unwrap().to_string_lossy(),
            ]
            .map(str::to_string)
        );
        // soffice converts a private copy, never the user's file in place:
        // same name (so the PDF keeps it), removed once verify returns.
        let input = Path::new(input);
        assert_eq!(input.file_name(), docx.file_name(), "{argv:?}");
        assert_ne!(input, docx, "{argv:?}");
        assert!(
            input
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("glasswork-office-source-")),
            "{argv:?}"
        );
        assert!(!input.exists(), "the staged copy outlived verify: {argv:?}");
    }

    /// The stall: a LibreOffice that never returns — what a profile-lock
    /// block looks like from here. Without a timeout this test never ends.
    ///
    /// The clock is paused, so the 120s wait elapses in virtual time while
    /// the stub is still really sleeping: the assertion is that the wait is
    /// bounded at all, not how long it takes to run.
    #[tokio::test(start_paused = true)]
    async fn render_times_out_when_the_office_binary_never_returns() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("soffice");
        std::fs::write(&binary, "#!/bin/sh\nsleep 600\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        STALLED_OFFICE
            .set(binary.to_str().unwrap().to_string())
            .unwrap();

        let docx = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
        let output_dir = dir.path().join("out");
        std::fs::create_dir_all(&output_dir).unwrap();
        let result = verify_artifact_with_office(
            &docx,
            &["Bulleted alpha".to_string()],
            true,
            Some(&output_dir),
            stalled_office,
        )
        .await
        .unwrap();

        assert_eq!(result["render"]["status"], "error", "{result}");
        assert_eq!(
            result["render"]["error"],
            "The renderer did not finish within 120s and was terminated.",
            "{result}"
        );
        assert!(!output_dir.join("report.pdf").exists(), "{result}");
        // A render that times out is still a failed verification, not a
        // pass with a footnote.
        assert_eq!(result["ok"], false, "{result}");
        // Every other check passed, so the guidance names the timeout and
        // allows one retry instead of "fix the artifact".
        assert_eq!(result["render"]["timedOut"], true, "{result}");
        assert_eq!(result["guidance"], RENDER_TIMED_OUT_GUIDANCE, "{result}");
    }

    /// The verify nudge forbids dropping render "only to reach ok:true", so
    /// each guidance that tells the model to re-run verify without render
    /// must also say that this drop is not the forbidden one.
    #[test]
    fn guidance_that_drops_render_reconciles_with_the_verify_nudge() {
        for guidance in [RENDER_UNAVAILABLE_GUIDANCE, RENDER_TIMED_OUT_GUIDANCE] {
            assert!(guidance.contains("verify without render"), "{guidance}");
            assert!(
                guidance.contains("is not weakening a failed check"),
                "{guidance}"
            );
        }
    }

    /// Verify the real DOCX fixture as a machine without LibreOffice would.
    fn verify_docx_without_office(expected: &[&str], render: bool) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
        let expected: Vec<String> = expected.iter().map(|text| text.to_string()).collect();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact_with_office(
                &path, &expected, render, None, no_office,
            ))
            .unwrap()
    }

    /// run_29947518: every expected string matched, the only failure was a
    /// DOCX render no installed program could perform, and the generic
    /// guidance forbade the one remedy. The result must still fail, and
    /// say what to do and what to tell the user.
    #[test]
    fn render_unavailable_as_the_only_failure_names_the_honest_remedy() {
        let result =
            verify_docx_without_office(&["GlassDocx conformance report", "Bulleted alpha"], true);
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["render"]["status"], "unavailable", "{result}");
        assert_eq!(result["package"]["ok"], true);
        assert_eq!(result["extraction"]["ok"], true);
        assert!(result["expectedText"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["found"] == true));

        assert_eq!(result["guidance"], RENDER_UNAVAILABLE_GUIDANCE);
        for required in [
            "no renderer for this format is installed on this machine",
            "Re-run verify without render",
            "tell the user plainly that the artifact was not visually checked",
            "is not weakening a failed check",
        ] {
            assert!(
                RENDER_UNAVAILABLE_GUIDANCE.contains(required),
                "missing {required:?}"
            );
        }

        // The remedy it names works: the same file without the render passes,
        // and a passing result carries no guidance.
        let without_render = verify_docx_without_office(&["Bulleted alpha"], false);
        assert_eq!(without_render["ok"], true, "{without_render}");
        assert!(without_render.get("guidance").is_none(), "{without_render}");
    }

    #[test]
    fn saved_literal_suffixes_match_exact_displays_not_rounded_raw_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multiples.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        for (row, format) in ["0.0x", "0.0\"x\"", "0.0\\x"].iter().enumerate() {
            sheet
                .write_number_with_format(
                    row as u32,
                    0,
                    329.3523643975629 + row as f64,
                    &rust_xlsxwriter::Format::new().set_num_format(*format),
                )
                .unwrap();
        }
        sheet
            .write_formula_with_format(
                3,
                0,
                rust_xlsxwriter::Formula::new("=1.4707094106993894")
                    .set_result("1.4707094106993894"),
                &rust_xlsxwriter::Format::new().set_num_format("0.00\"x\""),
            )
            .unwrap();
        workbook.save(&path).unwrap();
        let mut checks = expected_text_checks(
            "",
            &[
                "329.4x", "1.47x", "329.5x", "329.4", "29.4x", "1.47%", "330.4x", "331.4x",
            ]
            .map(String::from),
        );
        supplement_saved_number_displays(&path, &mut checks);
        for (check, expected) in checks
            .iter()
            .zip([true, true, false, false, false, false, true, true])
        {
            assert_eq!(check["found"], expected, "{check}");
        }
        assert_eq!(checks[1]["foundIn"], "formatted_cell");
    }

    #[test]
    fn saved_numeric_display_matches_rounding_without_weakening_raw_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("display.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet
            .write_number_with_format(
                0,
                0,
                1.0 / 9.0,
                &rust_xlsxwriter::Format::new().set_num_format("0.0%"),
            )
            .unwrap();
        sheet
            .write_number_with_format(
                1,
                0,
                1234.567,
                &rust_xlsxwriter::Format::new().set_num_format("$#,##0.00"),
            )
            .unwrap();
        sheet
            .write_number_with_format(
                2,
                0,
                -0.07555,
                &rust_xlsxwriter::Format::new().set_num_format("0.00%"),
            )
            .unwrap();
        workbook.save(&path).unwrap();
        let probes = [
            "11.1%",
            "$1,234.57",
            "-7.56%",
            "11.2%",
            "$1,234.58",
            "7.56%",
            "0.111",
            "1.0 / 9.0",
        ];
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact(
                &path,
                &probes.map(String::from),
                false,
                None,
            ))
            .unwrap();
        for (index, found) in [true, true, true, false, false, false, false, false]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                result["expectedText"][index]["found"], found,
                "{}: {result}",
                probes[index]
            );
        }
        assert_eq!(result["expectedText"][0]["foundIn"], "formatted_cell");
        assert_eq!(result["expectedText"][0]["cell"], "A1");
    }

    /// A workbook whose zip opens but whose sheet part Excel, LibreOffice
    /// and openpyxl cannot parse (a raw U+000B, as exports wrote before
    /// they escaped it) used to verify `package.ok: true`.
    #[test]
    fn a_part_no_reader_can_parse_fails_the_package_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .write_string(0, 0, "Slide text second line")
            .unwrap();
        workbook.save(&path).unwrap();
        let verify = |path: &Path| {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(verify_artifact(path, &[], false, None))
                .unwrap()
        };
        let clean = verify(&path);
        assert_eq!(clean["package"]["ok"], true, "{clean}");
        let sst = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/sharedStrings.xml").unwrap()
        };
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            std::collections::BTreeMap::from([(
                "xl/sharedStrings.xml".to_string(),
                sst.replace("text second", "text\u{B}second").into_bytes(),
            )]),
        )
        .unwrap();
        let broken = verify(&path);
        assert_eq!(broken["ok"], false, "{broken}");
        assert_eq!(broken["package"]["ok"], false, "{broken}");
        assert_eq!(
            broken["package"]["error"],
            "Malformed XML part xl/sharedStrings.xml: character U+000B is not allowed in XML"
        );
    }

    /// Excel writes a carriage return in cell text as `_x000D_`, and the
    /// in-place export writes control characters the same way. Calamine
    /// keeps those escapes as text, so an agent verifying text it just
    /// wrote saw `line1_x000D_` and the expectedText check failed.
    #[test]
    fn workbook_text_reads_excel_string_escapes_as_their_characters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("escapes.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "line1\r\nline2").unwrap();
        sheet.write_string(1, 0, "keep _x005F_ literal").unwrap();
        workbook.save(&path).unwrap();
        let sst = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/sharedStrings.xml").unwrap()
        };
        assert!(sst.contains("line1_x000D_"), "{sst}");
        let expected = [
            "line1\r\nline2".to_string(),
            "keep _x005F_ literal".to_string(),
        ];
        let verified = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact(&path, &expected, false, None))
            .unwrap();
        assert_eq!(verified["ok"], true, "{verified}");
        assert_eq!(
            verified["structure"]["sheets"][0]["sampleRows"][0],
            serde_json::json!(["line1\r\nline2"]),
            "{verified}"
        );
    }

    #[test]
    fn render_unavailable_never_masks_a_real_failure() {
        let generic = "A required verification check failed. Fix the artifact or report the mismatch; do not remove or weaken the failed check merely to obtain ok:true.";
        let missing_text = verify_docx_without_office(
            &["GlassDocx conformance report", "Absent from the memo"],
            true,
        );
        assert_eq!(missing_text["ok"], false);
        assert_eq!(missing_text["render"]["status"], "unavailable");
        assert_eq!(missing_text["guidance"], generic);

        // A package that will not open, beside the same unavailable render.
        let dir = tempfile::tempdir().unwrap();
        let corrupt = dir.path().join("corrupt.docx");
        std::fs::write(&corrupt, b"not a zip").unwrap();
        let corrupt = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact_with_office(
                &corrupt,
                &[],
                true,
                None,
                no_office,
            ))
            .unwrap();
        assert_eq!(corrupt["package"]["ok"], false, "{corrupt}");
        assert_eq!(corrupt["render"]["status"], "unavailable", "{corrupt}");
        assert_eq!(corrupt["guidance"], generic);

        // A renderer that exists and failed is a real failure too.
        for status in ["error", "unsupported", "not_run"] {
            let render = serde_json::json!({"requested": true, "status": status});
            assert_eq!(failure_guidance(true, &render), generic, "{status}");
        }
        // A timeout never masks a real failure either.
        assert_eq!(
            failure_guidance(
                false,
                &serde_json::json!({"status": "error", "timedOut": true})
            ),
            generic
        );
    }

    /// A rendered slide carries its browser-engine layout check: stale with
    /// no browser installed (the probe never downloads one), naming why, and
    /// outside `ok`. Without a render there is no check.
    #[test]
    fn a_rendered_slide_carries_its_layout_check_and_it_is_stale_without_a_browser() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides/report.pptx");
        let dir = tempfile::tempdir().unwrap();
        let verify = |render| {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(verify_artifact_with_render_page(
                    &path,
                    &[],
                    render,
                    Some(dir.path()),
                    no_office,
                    2,
                ))
                .unwrap()
        };
        let rendered = verify(true);
        assert_eq!(rendered["render"]["backend"], "glass_slides", "{rendered}");
        assert_eq!(rendered["ok"], true, "{rendered}");
        let oracle = &rendered["layoutOracle"];
        assert_eq!(oracle["status"], "stale", "{rendered}");
        assert_eq!(oracle["slide_index"], 1, "{rendered}");
        assert!(
            oracle["detail"].as_str().unwrap().contains("not installed"),
            "{rendered}"
        );
        assert_eq!(
            oracle["tolerance_pt"],
            crate::glass_slides_oracle::TOLERANCE_PT
        );
        assert!(verify(false).get("layoutOracle").is_none());
    }

    #[test]
    fn failed_verify_result_carries_the_guidance() {
        let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tool.execute(serde_json::json!({
                "path": path.to_string_lossy(),
                "expectedText": ["Absent from the memo"],
            })));
        let value: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(value["ok"], false, "{value}");
        assert_eq!(value["guidance"], VERIFY_FAILED_GUIDANCE);
    }

    #[tokio::test]
    async fn verify_names_the_path_it_could_not_stat() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ArtifactVerifyTool::with_cwd(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        );
        let result = tool
            .execute(serde_json::json!({"path": "missing.docx"}))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains(&dir.path().join("missing.docx").display().to_string()),
            "{error}"
        );
        assert!(
            error.contains("relative targets resolve from the working directory"),
            "{error}"
        );
    }

    #[test]
    fn same_size_same_mtime_rewrite_between_checks_and_finish_invalidates_verification() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rewritten.pdf");
        std::fs::write(&path, b"original").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let verified = crate::glass_pdf::PdfRevision::of(b"original");
        let checks = serde_json::json!({"ok": true});
        std::fs::write(&path, b"modified").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let result = bind_pdf_verification_to_current_file(&path, &verified, checks);
        assert_eq!(result["ok"], false);
        assert_eq!(result["revisionCheck"]["ok"], false);
        assert_eq!(result["revision"], serde_json::json!(verified));
        assert_eq!(
            result["revisionCheck"]["currentRevision"],
            serde_json::json!(crate::glass_pdf::PdfRevision::of(b"modified"))
        );
    }

    #[test]
    fn missing_file_at_finish_cannot_keep_a_successful_verification() {
        let dir = tempfile::tempdir().unwrap();
        let result = bind_pdf_verification_to_current_file(
            &dir.path().join("removed.pdf"),
            &crate::glass_pdf::PdfRevision::of(b"removed"),
            serde_json::json!({"ok": true}),
        );
        assert_eq!(result["ok"], false);
        assert_eq!(result["revisionCheck"]["ok"], false);
    }

    #[test]
    fn valid_pdf_reports_the_checked_revision_and_unchecked_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("valid.pdf");
        crate::document_extract::create_text_pdf(&path, "Fixture", "Account A: 25").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        if let Err(error) = crate::glass_pdf::PdfDocument::open(bytes.clone()) {
            if error.is_backend_unavailable() {
                eprintln!("Skipping valid PDF check: {error}");
                return;
            }
            panic!("fixture could not open: {error}");
        }
        let result =
            verify_pdf_snapshot(&path, bytes.clone(), &["Account A: 25".into()], false, None);
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(
            result["revision"],
            serde_json::json!(crate::glass_pdf::PdfRevision::of(&bytes))
        );
        assert_eq!(
            result["verificationScope"]["hiddenContentRemoval"],
            "not_checked"
        );
        assert_eq!(
            result["verificationScope"]["visualCorrectness"],
            "not_checked"
        );
    }
}

/// Hand tests that need software CI does not install. These live OUTSIDE
/// `pdf_reliability_tests` on purpose: CI runs that module by name and
/// requires every matching test to actually execute (`0 ignored`), so that
/// nobody can silence a reliability regression with `#[ignore]`. An
/// environment-gated test inside it would break that guarantee for a reason
/// that has nothing to do with reliability — so it lives here instead.
#[cfg(test)]
mod office_render_hand_tests {
    use super::*;

    /// The hand test for a machine that HAS LibreOffice, the one thing a
    /// stub cannot stand in for:
    ///
    /// ```text
    /// cargo test --lib -- --ignored installed_libreoffice
    /// ```
    ///
    /// Ignored by default because neither CI nor most dev machines have
    /// LibreOffice. It asserts instead of skipping, so running it
    /// deliberately on a machine that has one cannot quietly pass.
    #[test]
    #[ignore = "needs LibreOffice installed; run with --ignored"]
    fn installed_libreoffice_renders_the_docx_fixture() {
        let binary = office_binary().expect(
            "no LibreOffice found: install it (brew install --cask libreoffice) before running \
             this test",
        );
        println!("office_binary() resolved to {binary}");

        let output_dir = tempfile::tempdir().unwrap();
        let docx = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(verify_artifact(
                &docx,
                &["Bulleted alpha".to_string()],
                true,
                Some(output_dir.path()),
            ))
            .unwrap();

        println!("{result:#}");
        assert_eq!(result["render"]["status"], "rendered", "{result}");
        assert_eq!(result["ok"], true, "{result}");
        // The converted PDF is rendered to a PNG for the agent to look at.
        assert!(result["render"]["pagePngPath"].is_string(), "{result}");
    }
}
