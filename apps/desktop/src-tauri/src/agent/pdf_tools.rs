//! `pdf_export`: GlassWork's host tool for the PDF work the canonical
//! GlassPDF catalog (`open_pdf` .. `save_pdf`, agent/glass_pdf_tools.rs)
//! does not cover, because it makes or reads files around one document
//! rather than editing one: typesetting HTML through the pinned Chromium,
//! plain-text PDFs, OCR to a text file, splitting one PDF into pages,
//! merging several into one, saving one drawn image as a PNG, the
//! verified-batch manifest and renderer readiness. It carries no alias of
//! the retired `pdf_edit`: every edit of an existing PDF goes through
//! `apply_pdf_edits`.
use super::office_support::{
    non_empty_string, normalize_fields, required_path, OfficeToolContext, PDF_FIELD_ALIASES,
};
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::security::sandbox::{FileOperation, FileSandbox};
use async_trait::async_trait;
use parking_lot::Mutex;
use regex::Regex;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

mod html_export_gate;
use html_export_gate::HtmlTextPolicy;

/// The tool's registered name.
pub(crate) const PDF_EXPORT_TOOL: &str = "pdf_export";

pub struct PdfExportTool {
    context: OfficeToolContext,
    /// Handed to every GlassPDF call: the run's Stop once `stopped_by`
    /// binds it, so a long page walk ends at the next page; never
    /// cancelled otherwise.
    hooks: Arc<dyn crate::glass_pdf::PdfHooks>,
    /// Whether this machine has an OCR engine
    /// ([`crate::document_extract::ocr_available`]), the gate behind
    /// `open_pdf`'s `capabilities.ocr` (which `inspect_pdf`'s ocr query also
    /// uses): without one, `ocr` is refused before it renders a page, and
    /// the Poppler/Tesseract fallback never runs.
    ocr: bool,
}

impl PdfExportTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            context: OfficeToolContext::new(sandbox, cwd),
            hooks: crate::glass_pdf::hooks_for(None),
            ocr: crate::document_extract::ocr_available(),
        }
    }

    /// [`Self::with_cwd`] with OCR availability given, so building the tool
    /// never probes the machine (`tesseract --version` off macOS).
    #[cfg(test)]
    pub(crate) fn with_ocr_pinned(
        sandbox: Arc<Mutex<FileSandbox>>,
        cwd: Option<String>,
        ocr: bool,
    ) -> Self {
        Self {
            context: OfficeToolContext::new(sandbox, cwd),
            hooks: crate::glass_pdf::hooks_for(None),
            ocr,
        }
    }

    /// Pin OCR availability instead of reading the machine.
    #[cfg(test)]
    fn with_ocr(mut self, ocr: bool) -> Self {
        self.ocr = ocr;
        self
    }

    /// Stop GlassPDF's page walks when `run_stop` is raised: the agent
    /// run's cancel flag, which the Stop button sets.
    pub fn stopped_by(mut self, run_stop: Option<&Arc<AtomicBool>>) -> Self {
        self.hooks = crate::glass_pdf::hooks_for(run_stop);
        self
    }
}

#[async_trait]
impl Tool for PdfExportTool {
    fn name(&self) -> &str {
        PDF_EXPORT_TOOL
    }

    fn description(&self) -> &str {
        "Make PDFs and files around them; never edits an existing PDF (open_pdf, \
         apply_pdf_edits and save_pdf do). Every write produces a NEW file and never \
         rewrites a source. create_pdf_from_html typesets a new formatted document from \
         self-contained HTML (letterhead, tables, styled text) through headless Chromium; \
         local assets use assets:[{name,path}] and asset:name URLs. Use textMode:image \
         for raster artwork, never invisible text to satisfy checks. Keep an editable \
         HTML or Slides source for later text/shape edits (a layered PPTX can be an output \
         chip; an HTML source stays in the trace); a flattened PDF is a preview. \
         create_text_pdf writes a plain single-font text PDF; split writes each page to \
         a new page-N.pdf and merge joins PDFs into one new file; both report what the \
         copies dropped; extract_image saves one image a page draws (inspect_pdf's \
         images query \
         lists page and index) as a new PNG, for reuse as an HTML asset; ocr writes \
         recognized text to a .txt/.md file (inspect_pdf's ocr query reads it into the \
         reply) and needs an OCR engine on this machine. runtime_info checks renderer and \
         OCR readiness without starting a download. publish_manifest verifies every PDF \
         member and atomically writes a JSON manifest of exact verified revisions only if \
         all supplied checks pass. Every result reports what was verified on the written \
         output."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["runtime_info", "publish_manifest", "create_pdf_from_html", "create_text_pdf", "split", "merge", "extract_image", "ocr"],
                    "description": "Required fields per action: create_pdf_from_html{outputPath, html, assets?:[{name,path}], textMode?:'selectable'|'image', imagePages?:[n]} — self-contained HTML with inline CSS, images as data: URIs or asset:name references, @page for size/margins; file/http image URLs are rejected; a blank page is refused in every mode, and selectable mode refuses a page without selectable text unless imagePages lists it; the result reads back pagesWithoutText, fonts{embedded, notEmbedded}, sizeGate, links (missingExternal), outline, tagged and imageDpi, and its warnings must be relayed; create_text_pdf{outputPath, title?, text?}; split{path, outputDir} — new page-N.pdf files only; merge{paths, outputPath} — reports the form fields, outline and /Info the copy dropped; extract_image{path, page, index, outputPath} — a new .png, never replacing a file; ocr{path, outputPath, maxPages?} — .txt or .md, never the source; refused when this machine has no OCR engine; runtime_info{}; publish_manifest{manifestPath, batch}."
                },
                "html": { "type": "string", "description": "For create_pdf_from_html: a complete HTML document. Fonts: Inter and JetBrains Mono are available by name; any other face depends on this machine's installed fonts unless inlined as a data: URI. External stylesheets, font sources and script src are refused, as is a font that fails to load. The result's fonts lists the faces the PDF embeds and those it does not. Headings become the PDF's outline." },
                "assets": {"type": "array", "maxItems": 32, "items": {"type": "object", "additionalProperties": false, "properties": {"name": {"type": "string", "pattern": "^[A-Za-z0-9_-]+$"}, "path": {"type": "string"}}, "required": ["name", "path"]}, "description": "For HTML creation: local PNG/JPEG files, at most 32 MB total. Reference each as asset:name in img src or CSS url(). The host checks read permissions and embeds the bytes; no local server or base64 in your call is needed."},
                "textMode": {"type": "string", "enum": ["selectable", "image"], "default": "selectable", "description": "For HTML creation: selectable requires a real text layer on every page not listed in imagePages. image permits raster/image-backed artwork and reports text availability separately; verify visible text with inspect request {type:'verify',textSource:'ocr',expectedText:[...],render:true}, then review the render. Never add invisible or tiny duplicate text to pass a check. Preserve an editable HTML/Slides source for object edits."},
                "imagePages": {"type": "array", "items": {"type": "integer", "minimum": 1}, "description": "For HTML creation in selectable mode: 1-based pages that are artwork (a cover image) and may lack selectable text; verify them with textSource:'ocr'. Any other textless page is refused, and so is a blank page even when listed; it is most often an overflow page, so fix the HTML."},
                "manifestPath": {"type": "string", "description": "For publish_manifest: .json destination, distinct from every input PDF. Publication records supplied checks and exact hashes; it does not make member files immutable or certify visual correctness."},
                "batch": super::artifact_verify_tool::pdf_manifest_batch_schema(),
                "path": { "type": "string", "description": "Source PDF for split, extract_image and ocr." },
                "page": { "type": "integer", "minimum": 1, "description": "For extract_image: the 1-based page that draws the image." },
                "index": { "type": "integer", "minimum": 0, "description": "For extract_image: the image's 0-based index on that page, as inspect_pdf's images query lists it." },
                "outputPath": { "type": "string", "description": "Output path for generated or merged PDFs, an extracted .png, or OCR text." },
                "outputDir": { "type": "string", "description": "Output directory for split pages." },
                "paths": { "type": "array", "items": { "type": "string" }, "description": "Input PDFs for merge." },
                "title": { "type": "string" },
                "text": { "type": "string" },
                "maxPages": { "type": "integer", "description": "OCR page cap. Default 5." }
            },
            "required": ["action"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        // The loop gates the model's RAW input, so fold the aliases
        // `execute` folds first: a path under `source`, `output` or `files`
        // is declared exactly as under its canonical key.
        let mut input = input.clone();
        normalize_fields(&mut input, PDF_FIELD_ALIASES);
        let input = &input;
        let action = input
            .get("action")
            .and_then(|value| value.as_str())
            .map(fold_pdf_action)
            .unwrap_or_default();
        let intent = ToolIntent::new(ToolCategory::Write);
        match action.as_str() {
            "runtime_info" => ToolIntent::new(ToolCategory::Read),
            "publish_manifest" => {
                let mut intent = intent.touching_arg(input, "manifestPath", FileOperation::Write);
                if let Some(batch) = input.get("batch").and_then(serde_json::Value::as_array) {
                    for member in batch {
                        intent = intent.touching_arg(member, "path", FileOperation::Read);
                    }
                }
                intent
            }
            "ocr" => intent
                .touching_arg(input, "path", FileOperation::Read)
                .touching_arg(input, "outputPath", FileOperation::Write),
            "create_text_pdf" => intent.touching_arg(input, "outputPath", FileOperation::Write),
            "create_pdf_from_html" => {
                let mut intent = intent.touching_arg(input, "outputPath", FileOperation::Write);
                if let Some(assets) = input.get("assets").and_then(serde_json::Value::as_array) {
                    for asset in assets {
                        intent = intent.touching_arg(asset, "path", FileOperation::Read);
                    }
                }
                intent
            }
            "split" => intent
                .touching_arg(input, "path", FileOperation::Read)
                .touching_arg(input, "outputDir", FileOperation::Write),
            "extract_image" => intent
                .touching_arg(input, "path", FileOperation::Read)
                .touching_arg(input, "outputPath", FileOperation::Write),
            "merge" => intent
                .touching_array(input, "paths", FileOperation::Read)
                .touching_arg(input, "outputPath", FileOperation::Write),
            _ => intent,
        }
    }

    fn side_effects(&self) -> &str {
        "runtime_info reads renderer readiness without starting a download. publish_manifest \
         replaces only its requested JSON manifest after every PDF member passes. Other actions \
         write a new file: generated or merged PDFs, split pages, an extracted PNG, or OCR text \
         output. A source PDF is never rewritten."
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing or invalid parameters",
            markers: &["Missing '", "example call:", "Example call:"],
            recovery_hint: "Call pdf_export with an object like {\"action\":\"merge\",\"paths\":[\"a.pdf\",\"b.pdf\"],\"outputPath\":\"combined.pdf\"}; known actions: runtime_info, publish_manifest (requires manifestPath and batch), create_pdf_from_html, create_text_pdf, split, merge, extract_image (requires page and index), ocr (requires outputPath). Edits of an existing PDF go through open_pdf and apply_pdf_edits.",
            preserve_original: true,
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        // Alias folding + all-problems-at-once validation happen up front;
        // the per-action "Missing ..." checks below survive as defense in
        // depth but are unreachable for validated inputs.
        let (action, input) = match parse_pdf_export_input(&input) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let result = match action.as_str() {
            "runtime_info" => {
                let status = crate::headless::chromium::resolve(false);
                let detail = status.detail();
                Ok(
                    serde_json::json!({"chromium": status, "detail": detail, "downloadRequested": false,
                    "nativePdf": {"state": "not_probed", "detail": "Native parser readiness is established by opening and verifying the actual PDF."},
                    "ocr": {"available": self.ocr, "detail": OCR_ENGINES}}),
                )
            }
            "publish_manifest" => {
                super::artifact_verify_tool::publish_pdf_manifest(&self.context, &input)
            }
            "ocr" => {
                let Some(path) = required_path(&self.context, &input, "path") else {
                    return ToolResult::error("Missing 'path' parameter");
                };
                let Some(output) = required_path(&self.context, &input, "outputPath") else {
                    return ToolResult::error("Missing 'outputPath' parameter");
                };
                if let Err(error) = self.context.check(&path, FileOperation::Read) {
                    return ToolResult::error(error);
                }
                if let Err(error) = self.context.check(&output, FileOperation::Write) {
                    return ToolResult::error(error);
                }
                // Before extraction starts, so a refused call reads nothing.
                if !self.ocr {
                    return ToolResult::error(format!(
                        "ocr is unavailable on this machine: it has no OCR engine ({OCR_ENGINES}). \
                         Nothing was read or written."
                    ));
                }
                if let Err(error) = refuse_ocr_output(&path, &output) {
                    return ToolResult::error(error);
                }
                let max_pages = input
                    .get("maxPages")
                    .and_then(|value| value.as_u64())
                    .map(|value| value.clamp(1, 50) as usize)
                    .unwrap_or(5);
                ocr_pdf_to_file(&path, &output, max_pages)
            }
            "create_pdf_from_html" => {
                let Some(output) = required_path(&self.context, &input, "outputPath") else {
                    return ToolResult::error("Missing 'outputPath' parameter");
                };
                if let Err(error) = self.context.check(&output, FileOperation::Write) {
                    return ToolResult::error(error);
                }
                let html = input
                    .get("html")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let policy = match HtmlTextPolicy::from_input(&input) {
                    Ok(policy) => policy,
                    Err(error) => return ToolResult::error(error),
                };
                embed_local_html_assets(&self.context, html, input.get("assets")).and_then(|html| {
                    create_pdf_from_html_with_mode(&output, &html, &policy, &self.hooks)
                })
            }
            "create_text_pdf" => {
                let Some(output) = required_path(&self.context, &input, "outputPath") else {
                    return ToolResult::error("Missing 'outputPath' parameter");
                };
                if let Err(error) = self.context.check(&output, FileOperation::Write) {
                    return ToolResult::error(error);
                }
                let title = input
                    .get("title")
                    .and_then(|value| value.as_str())
                    .unwrap_or("GlassWork PDF");
                let text = input
                    .get("text")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                crate::document_extract::create_text_pdf(&output, title, text)
            }
            "split" => {
                let Some(path) = required_path(&self.context, &input, "path") else {
                    return ToolResult::error("Missing 'path' parameter");
                };
                let Some(output_dir) = required_path(&self.context, &input, "outputDir") else {
                    return ToolResult::error("Missing 'outputDir' parameter");
                };
                if let Err(error) = self.context.check(&path, FileOperation::Read) {
                    return ToolResult::error(error);
                }
                if let Err(error) = self.context.check(&output_dir, FileOperation::Write) {
                    return ToolResult::error(error);
                }
                crate::glass_pdf::split(&path, &output_dir, &self.hooks)
                    .map_err(String::from)
                    .and_then(|report| {
                        serde_json::to_value(report).map_err(|error| error.to_string())
                    })
            }
            "merge" => {
                let paths = input
                    .get("paths")
                    .and_then(|value| value.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|value| value.as_str())
                            .map(|value| self.context.resolve(value))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let Some(output) = required_path(&self.context, &input, "outputPath") else {
                    return ToolResult::error("Missing 'outputPath' parameter");
                };
                for path in &paths {
                    if let Err(error) = self.context.check(path, FileOperation::Read) {
                        return ToolResult::error(error);
                    }
                }
                if let Err(error) = self.context.check(&output, FileOperation::Write) {
                    return ToolResult::error(error);
                }
                crate::glass_pdf::merge(&paths, &output, &self.hooks)
                    .map_err(String::from)
                    .and_then(|report| {
                        serde_json::to_value(report).map_err(|error| error.to_string())
                    })
            }
            "extract_image" => {
                let (Some(path), Some(output)) = (
                    required_path(&self.context, &input, "path"),
                    required_path(&self.context, &input, "outputPath"),
                ) else {
                    return ToolResult::error("Missing 'path' or 'outputPath' parameter");
                };
                let (Some(page), Some(index)) = (
                    input.get("page").and_then(serde_json::Value::as_u64),
                    input.get("index").and_then(serde_json::Value::as_u64),
                ) else {
                    return ToolResult::error("Missing 'page' or 'index' parameter");
                };
                if let Err(error) = self.context.check(&path, FileOperation::Read) {
                    return ToolResult::error(error);
                }
                if let Err(error) = self.context.check(&output, FileOperation::Write) {
                    return ToolResult::error(error);
                }
                crate::glass_pdf::extract_image(
                    &path,
                    page as usize,
                    index as usize,
                    &output,
                    &self.hooks,
                )
                .map_err(String::from)
                .and_then(|report| serde_json::to_value(report).map_err(|error| error.to_string()))
            }
            other => Err(format!("Unsupported pdf_export action '{other}'")),
        };
        match result {
            Ok(value) if action == "publish_manifest" && value["published"] != true => {
                let report = ToolResult::ok(value);
                ToolResult::error("PDF batch verification failed; no manifest was published")
                    .with_output(report.output.unwrap_or_default())
            }
            Ok(value) => ToolResult::ok(value),
            Err(error) => ToolResult::error(error),
        }
    }
}

const PDF_EXPORT_EXAMPLE: &str = r#"{"action":"runtime_info"}"#;

/// The engines `ocr` can use, in the order it tries them.
const OCR_ENGINES: &str = "macOS Vision, else Tesseract on PATH; Poppler's pdftoppm renders \
     pages only when PDFium cannot";

/// Required fields and a worked example per `pdf_export` action, mirroring
/// `APPLY_OPERATION_TYPES` in spreadsheet_model_tools: a failed merge call
/// must see a merge example, not one it has to translate.
pub(crate) const PDF_EXPORT_ACTIONS: &[(&str, &[&str], &str)] = &[
    ("runtime_info", &[], PDF_EXPORT_EXAMPLE),
    (
        "publish_manifest",
        &["manifestPath", "batch"],
        r#"{"action":"publish_manifest","manifestPath":"final/manifest.json","batch":[{"clientId":"Account-A","path":"final/account-a.pdf","expectedText":["Account-A","25"],"render":true}]}"#,
    ),
    (
        "ocr",
        &["path", "outputPath"],
        r#"{"action":"ocr","path":"scan.pdf","outputPath":"scan.txt","maxPages":5}"#,
    ),
    (
        "create_pdf_from_html",
        &["outputPath", "html"],
        r#"{"action":"create_pdf_from_html","outputPath":"letter.pdf","html":"<!doctype html><html><head><style>@page{size:Letter;margin:1in}body{font-family:Inter}</style></head><body><h1>Title</h1><p>Body</p></body></html>"}"#,
    ),
    (
        "create_text_pdf",
        &["outputPath"],
        r#"{"action":"create_text_pdf","outputPath":"memo.pdf","title":"Memo","text":"Body text"}"#,
    ),
    (
        "split",
        &["path", "outputDir"],
        r#"{"action":"split","path":"report.pdf","outputDir":"pages"}"#,
    ),
    (
        "merge",
        &["paths", "outputPath"],
        r#"{"action":"merge","paths":["a.pdf","b.pdf"],"outputPath":"combined.pdf"}"#,
    ),
    (
        "extract_image",
        &["path", "page", "index", "outputPath"],
        r#"{"action":"extract_image","path":"brochure.pdf","page":1,"index":0,"outputPath":"logo.png"}"#,
    ),
];

/// Whether this `pdf_export` call writes a PDF deliverable the loop must
/// verify: a text PDF, split pages or a merged PDF. create_pdf_from_html
/// reads its own print back; extract_image writes a PNG and ocr text;
/// runtime_info and publish_manifest write no PDF. The call is parsed as
/// `execute` parses it, so `{"op":"createTextPdf"}` counts and a call
/// `execute` refuses (it writes nothing) does not.
pub(crate) fn writes_verifiable_pdf(input: &serde_json::Value) -> bool {
    parse_pdf_export_input(input)
        .is_ok_and(|(action, _)| matches!(action.as_str(), "create_text_pdf" | "split" | "merge"))
}

/// Fold "createTextPdf" / "create-text-pdf" / "CREATE_TEXT_PDF" onto the
/// canonical snake_case action name.
fn fold_pdf_action(raw: &str) -> String {
    let raw = raw.trim();
    if !raw.chars().any(|ch| ch.is_ascii_lowercase()) {
        return raw.to_ascii_lowercase().replace(['-', ' '], "_");
    }
    let mut folded = String::with_capacity(raw.len() + 4);
    for ch in raw.chars() {
        if ch.is_ascii_uppercase() {
            if !folded.is_empty() && !folded.ends_with('_') {
                folded.push('_');
            }
            folded.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '-' | ' ') {
            if !folded.is_empty() && !folded.ends_with('_') {
                folded.push('_');
            }
        } else {
            folded.push(ch);
        }
    }
    folded
}

/// `maxPages`, `page` or `index` sent as a string ("5"). Only an
/// unambiguous integer coerces; anything else is left for validation or
/// the action arm's own default.
fn coerce_pdf_scalars(input: &mut serde_json::Value) {
    let Some(object) = input.as_object_mut() else {
        return;
    };
    for field in ["maxPages", "page", "index"] {
        if let Some(serde_json::Value::String(text)) = object.get(field) {
            if let Ok(number) = text.trim().parse::<i64>() {
                object.insert(field.to_string(), serde_json::Value::from(number));
            }
        }
    }
}

/// Pure input validation for `pdf_export`. Folds aliases, normalizes the
/// action name, and reports every missing field for that action at once
/// with a worked example of THAT action. Returns the canonical action name
/// plus the normalized input the action arms consume. `pub(crate)` so the
/// loop's circuit-breaker tests can exercise the real error text.
pub(crate) fn parse_pdf_export_input(
    input: &serde_json::Value,
) -> Result<(String, serde_json::Value), String> {
    let mut normalized = input.clone();
    normalize_fields(&mut normalized, PDF_FIELD_ALIASES);
    coerce_pdf_scalars(&mut normalized);
    let action = normalized
        .get("action")
        .and_then(|value| value.as_str())
        .map(fold_pdf_action)
        .unwrap_or_default();
    let Some((name, required, example)) = PDF_EXPORT_ACTIONS
        .iter()
        .find(|(name, _, _)| *name == action)
    else {
        let known = PDF_EXPORT_ACTIONS
            .iter()
            .map(|(name, _, _)| *name)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Unsupported pdf_export action '{action}' (known actions: {known}). Edits of an \
             existing PDF go through open_pdf, apply_pdf_edits and save_pdf. Valid example \
             call: {PDF_EXPORT_EXAMPLE}"
        ));
    };
    let mut problems = Vec::new();
    for field in *required {
        match *field {
            "paths" => {
                let count = normalized
                    .get("paths")
                    .and_then(|value| value.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter(|item| item.as_str().is_some_and(|p| !p.trim().is_empty()))
                            .count()
                    })
                    .unwrap_or(0);
                if count == 0 {
                    problems
                        .push("Missing 'paths' (array of input PDF paths to merge)".to_string());
                }
            }
            "batch" => {
                if normalized
                    .get("batch")
                    .and_then(serde_json::Value::as_array)
                    .is_none_or(|batch| batch.is_empty())
                {
                    problems.push("Missing 'batch' (non-empty array of PDF members)".to_string());
                }
            }
            "page" => {
                if normalized
                    .get("page")
                    .and_then(serde_json::Value::as_u64)
                    .is_none_or(|page| page == 0)
                {
                    problems.push("Missing 'page' (1-based page number)".to_string());
                }
            }
            "index" => {
                if normalized
                    .get("index")
                    .and_then(serde_json::Value::as_u64)
                    .is_none()
                {
                    problems.push(
                        "Missing 'index' (0-based, as inspect_pdf's images query lists it)"
                            .to_string(),
                    );
                }
            }
            field => {
                if non_empty_string(&normalized, field).is_none() {
                    problems.push(format!("Missing '{field}'"));
                }
            }
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "{}. Valid {name} example call: {example}",
            problems.join("; ")
        ));
    }
    if *name == "create_pdf_from_html" {
        HtmlTextPolicy::from_input(&normalized)?;
        html_assets(normalized.get("assets"))?;
    }
    if *name == "extract_image"
        && !non_empty_string(&normalized, "outputPath")
            .is_some_and(|output| output.to_ascii_lowercase().ends_with(".png"))
    {
        return Err(format!(
            "extract_image writes a PNG; outputPath must end in .png. Valid {name} example \
             call: {example}"
        ));
    }
    Ok(((*name).to_string(), normalized))
}

const HTML_FONT_INTER_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
const HTML_FONT_INTER_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");
const HTML_FONT_MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf");

/// `@font-face` rules for the bundled faces, inlined as data URIs.
///
/// The print browser has no fonts of ours installed, so an HTML document
/// naming `Inter` gets the browser's
/// fallback face unless the bytes travel with the page. Prepending these
/// makes the two faces the app already ships available to every document
/// by name; anything else must be inlined by the author.
fn embedded_font_css() -> String {
    use base64::Engine as _;
    let engine = base64::engine::general_purpose::STANDARD;
    format!(
        "<style>\
         @font-face{{font-family:'Inter';font-weight:400;src:url(data:font/ttf;base64,{}) format('truetype');}}\
         @font-face{{font-family:'Inter';font-weight:600;src:url(data:font/ttf;base64,{}) format('truetype');}}\
         @font-face{{font-family:'Inter';font-weight:700;src:url(data:font/ttf;base64,{}) format('truetype');}}\
         @font-face{{font-family:'JetBrains Mono';font-weight:400;src:url(data:font/ttf;base64,{}) format('truetype');}}\
         </style>",
        engine.encode(HTML_FONT_INTER_REGULAR),
        engine.encode(HTML_FONT_INTER_SEMIBOLD),
        engine.encode(HTML_FONT_INTER_SEMIBOLD),
        engine.encode(HTML_FONT_MONO),
    )
}

/// Inject the bundled fonts into a document. After `<head>` when there is
/// one, otherwise at the very top; either way before the author's own CSS,
/// so an author who inlines a different `Inter` wins the cascade.
pub(crate) fn with_embedded_fonts(html: &str) -> String {
    let fonts = embedded_font_css();
    if let Some(index) = html.find("<head>") {
        let split = index + "<head>".len();
        format!("{}{}{}", &html[..split], fonts, &html[split..])
    } else {
        format!("{fonts}{html}")
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HtmlAsset {
    name: String,
    path: String,
}

fn valid_html_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn html_assets(value: Option<&serde_json::Value>) -> Result<Vec<HtmlAsset>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let assets: Vec<HtmlAsset> = serde_json::from_value(value.clone())
        .map_err(|error| format!("Invalid 'assets': expected [{{name,path}}]: {error}"))?;
    if assets.len() > 32 {
        return Err("HTML creation allows at most 32 local assets".into());
    }
    let mut names = std::collections::HashSet::new();
    for asset in &assets {
        if !valid_html_asset_name(&asset.name)
            || asset.path.trim().is_empty()
            || !names.insert(&asset.name)
        {
            return Err("Each HTML asset needs a unique name (1-80 letters, digits, _ or -) and a non-empty path".into());
        }
    }
    Ok(assets)
}

fn html_asset_reference<'a>(captures: &regex::Captures<'a>) -> &'a str {
    captures
        .iter()
        .skip(1)
        .flatten()
        .next()
        .expect("asset reference regex always captures one alternative")
        .as_str()
}

fn validate_html_asset_references(
    html: &str,
    references: &Regex,
    assets: &[HtmlAsset],
) -> Result<(), String> {
    for captures in references.captures_iter(html) {
        let reference = html_asset_reference(&captures);
        let name = &reference["asset:".len()..];
        if !valid_html_asset_name(name) {
            let declared_prefix = assets
                .iter()
                .filter(|asset| {
                    name.strip_prefix(&asset.name).is_some_and(|suffix| {
                        !suffix.is_empty()
                            && !suffix.as_bytes()[0].is_ascii_alphanumeric()
                            && !matches!(suffix.as_bytes()[0], b'_' | b'-')
                    })
                })
                .max_by_key(|asset| asset.name.len());
            let hint = declared_prefix.map_or_else(
                String::new,
                |asset| {
                    format!(
                        " Declared asset '{}' must be referenced exactly as 'asset:{}' (without a file extension).",
                        asset.name, asset.name
                    )
                },
            );
            return Err(format!(
                "Invalid HTML asset reference '{reference}'.{hint} Accepted syntax is 'asset:<name>', where <name> is 1-80 letters, digits, _ or -."
            ));
        }
        if !assets.iter().any(|asset| asset.name == name) {
            return Err(format!(
                "Undeclared HTML asset reference '{reference}'; add name '{name}' and its path to assets, then reference it exactly as 'asset:{name}'. Accepted syntax is 'asset:<name>'."
            ));
        }
    }
    Ok(())
}

/// Resolve only explicitly declared assets through host policy. Tokens use
/// a reserved scheme, so replacement works in both HTML attributes and CSS
/// without interpolating paths into browser URLs or teaching the model base64.
fn embed_local_html_assets(
    context: &OfficeToolContext,
    html: &str,
    value: Option<&serde_json::Value>,
) -> Result<String, String> {
    use base64::Engine as _;
    use std::io::Read as _;
    const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024;
    let assets = html_assets(value)?;
    // Match CSS url(...) first so its final ')' remains a delimiter; unquoted HTML
    // starts at '=' because parentheses belong to an unquoted attribute value.
    let references = Regex::new(
        r#"(?i:url)\(\s*(?:"\s*(asset:[^"]*)"|'\s*(asset:[^']*)'|(asset:[^)"'{}\s;<>]*))\s*\)|"\s*(asset:[^"]*)"|'\s*(asset:[^']*)'|(?:=\s*)(asset:[^\s"'`=<>]*)"#,
    )
    .map_err(|error| error.to_string())?;
    validate_html_asset_references(html, &references, &assets)?;

    let mut replacements = std::collections::HashMap::new();
    let mut total = 0;
    for asset in assets {
        let path = context.resolve(&asset.path);
        context.check(&path, FileOperation::Read)?;
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .and_then(|file| {
                file.take((MAX_ASSET_BYTES - total + 1) as u64)
                    .read_to_end(&mut bytes)
            })
            .map_err(|error| {
                format!(
                    "Could not read HTML asset '{}': {}",
                    asset.name,
                    crate::utils::describe_read_error(&error)
                )
            })?;
        total += bytes.len();
        if total > MAX_ASSET_BYTES {
            return Err("HTML local assets exceed the 32 MB total limit".into());
        }
        let mime = match image::guess_format(&bytes) {
            Ok(image::ImageFormat::Png) => "image/png",
            Ok(image::ImageFormat::Jpeg) => "image/jpeg",
            _ => {
                return Err(format!(
                    "HTML asset '{}' must contain PNG or JPEG bytes",
                    asset.name
                ))
            }
        };
        let (width, height) = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|error| error.to_string())?
            .into_dimensions()
            .map_err(|error| format!("Invalid HTML asset '{}': {error}", asset.name))?;
        if u64::from(width) * u64::from(height) > 100_000_000 {
            return Err(format!(
                "HTML asset '{}' exceeds the 100 megapixel limit",
                asset.name
            ));
        }
        replacements.insert(
            asset.name,
            format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ),
        );
    }
    Ok(references
        .replace_all(html, |captures: &regex::Captures<'_>| {
            let matched = captures.get(0).unwrap().as_str();
            let reference = html_asset_reference(captures);
            let replacement = &replacements[&reference["asset:".len()..]];
            matched.replacen(reference, replacement, 1)
        })
        .into_owned())
}

/// Default document creation retains the selectable-text gate. Image-backed
/// artwork explicitly opts out and reports its actual text availability.
#[cfg(test)]
pub(crate) fn create_pdf_from_html(output: &Path, html: &str) -> Result<serde_json::Value, String> {
    create_pdf_from_html_with_mode(
        output,
        html,
        &HtmlTextPolicy::default(),
        &crate::glass_pdf::hooks_for(None),
    )
}

/// Print `html` through the pinned Chromium, hold the print to
/// [`html_export_gate::check_print`] and only then write it: a refused or
/// failed attempt cannot replace an existing file.
fn create_pdf_from_html_with_mode(
    output: &Path,
    html: &str,
    policy: &HtmlTextPolicy,
    hooks: &Arc<dyn crate::glass_pdf::PdfHooks>,
) -> Result<serde_json::Value, String> {
    if html.trim().is_empty() {
        return Err("Missing non-empty 'html'".to_string());
    }
    let bytes = match crate::headless::print_to_pdf(with_embedded_fonts(html)) {
        Ok(bytes) => bytes,
        Err(crate::headless::HeadlessError::Unavailable(status)) => {
            return Err(format!(
                "create_pdf_from_html needs the pinned Chromium, which is not ready: {} \
                 If a download just started, retry in a minute; meanwhile create_text_pdf \
                 still works for plain text.",
                status.detail()
            ));
        }
        Err(error) => return Err(format!("HTML to PDF failed: {error}")),
    };
    let report = html_export_gate::check_print(&bytes, html, policy, hooks)?;
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create dir: {error}"))?;
    }
    crate::utils::write_file_atomically(output, &bytes)?;
    let mut result = serde_json::json!({
        "path": output.to_string_lossy(), "fileSize": bytes.len(),
        "engine": format!("chromium r{}", crate::headless::chromium::PINNED_REVISION),
        "textMode": policy.mode, "assetsDecoded": true, "visualCorrectness": "not_checked",
    });
    result
        .as_object_mut()
        .expect("the result is an object")
        .extend(report);
    Ok(result)
}

/// What `inspect` reports about a PDF, all of it read through GlassPDF:
/// the page count, the encryption and `/P` permissions
/// (`readerDescriptor.permissions`), and the PDFium-counted form fields. A
/// file GlassPDF will not open is reported with its failure's kind
/// (`password_required`, `malformed`, ...), never guessed at from its
/// bytes. Only a missing PDFium library earns the byte scan, and the result
/// says so: `pageCountSource` names it, and its `/Encrypt` and `/AcroForm`
/// findings keep `Hint` in their names.
pub(crate) fn inspect_pdf_summary(
    path: &Path,
    hooks: &Arc<dyn crate::glass_pdf::PdfHooks>,
) -> Result<serde_json::Value, String> {
    use crate::glass_pdf::PdfErrorKind;
    // A Stop is the run's answer, not a document that failed to open.
    const STOPPED: &str = "PDF inspection stopped by the user before it finished.";
    let file_size = std::fs::metadata(path)
        .map_err(|error| format!("Could not read PDF: {error}"))?
        .len();
    let descriptor = match crate::glass_pdf::open(&path.to_string_lossy(), hooks) {
        Ok(descriptor) => descriptor,
        Err(error) if error.kind == PdfErrorKind::Cancelled => return Err(STOPPED.to_string()),
        Err(error) if error.is_backend_unavailable() => return inspect_pdf_bytes(path, &error),
        Err(error) => {
            return Ok(serde_json::json!({
                "path": path.to_string_lossy(),
                "fileSize": file_size,
                "pageCount": null,
                "readerAvailable": false,
                "openFailure": {
                    "kind": pdf_error_kind_name(error.kind),
                    "message": error.message,
                },
            }))
        }
    };
    let form_field_count = match crate::glass_pdf::form_fields(path, hooks) {
        Ok(fields) => Some(fields.len()),
        Err(error) if error.kind == PdfErrorKind::Cancelled => return Err(STOPPED.to_string()),
        Err(_) => None,
    };
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "fileSize": file_size,
        "pageCount": descriptor.pages.len(),
        "pageCountSource": "pdfium",
        "readerAvailable": true,
        // Permissions PDFium cannot read (an AES-256 R5/R6 handler) are
        // null, and only an encrypted file has them.
        "encrypted": descriptor.permissions.is_none_or(|permissions| permissions.encrypted),
        "readerDescriptor": descriptor,
        // PDFium-counted, so an agent's first look already says whether to
        // fill fields or overlay coordinates. Null when the read failed.
        "formFieldCount": form_field_count,
        "flatForm": form_field_count.map(|count| count == 0),
    }))
}

/// `inspect` without PDFium: what a scan of the raw bytes suggests, and
/// labelled as exactly that. Fields and pages inside compressed object
/// streams are invisible to it.
fn inspect_pdf_bytes(
    path: &Path,
    unavailable: &crate::glass_pdf::PdfError,
) -> Result<serde_json::Value, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("Could not read PDF: {error}"))?;
    let raw = String::from_utf8_lossy(&bytes);
    let page_count = Regex::new(r"/Type\s*/Page\b")
        .map(|regex| regex.find_iter(&raw).count())
        .unwrap_or(0);
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "fileSize": bytes.len(),
        "pageCount": page_count,
        "pageCountSource": "byte-scan (PDFium library unavailable)",
        "readerAvailable": false,
        "openFailure": {
            "kind": pdf_error_kind_name(unavailable.kind),
            "message": unavailable.message,
        },
        "encryptedHint": raw.contains("/Encrypt"),
        "formHint": raw.contains("/AcroForm"),
    }))
}

/// A GlassPDF failure kind as `inspect` names it. No wildcard arm: a new
/// kind fails to compile here until it has a name.
fn pdf_error_kind_name(kind: crate::glass_pdf::PdfErrorKind) -> &'static str {
    use crate::glass_pdf::PdfErrorKind::*;
    match kind {
        BackendUnavailable => "backend_unavailable",
        Malformed => "malformed",
        PasswordRequired => "password_required",
        PasswordIncorrect => "password_incorrect",
        InvalidRequest => "invalid_request",
        Unsupported => "unsupported",
        SignedRewriteRefused => "signed_rewrite_refused",
        EncryptedRewriteRefused => "encrypted_rewrite_refused",
        StaleRevision => "stale_revision",
        LimitExceeded => "limit_exceeded",
        Cancelled => "cancelled",
        Io => "io",
        Backend => "backend",
    }
}

/// OCR writes plain text to a new file: never over its source (under any
/// spelling of the path) and never into a `.pdf` name.
fn refuse_ocr_output(source: &Path, output: &Path) -> Result<(), String> {
    const CHOOSE: &str = "choose a new .txt or .md outputPath";
    // A source that cannot be read says so, rather than being compared.
    std::fs::metadata(source)
        .map_err(|error| format!("Could not read {}: {error}", source.display()))?;
    // The PDF writers' guard, which resolves `..` the way the write will
    // (after it creates missing parents), not lexically.
    if crate::glass_pdf::same_file(source, output) {
        return Err(format!(
            "ocr writes a new text file, but outputPath resolves to the source PDF; {CHOOSE}"
        ));
    }
    if output
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
    {
        return Err(format!("ocr writes plain text, not a PDF; {CHOOSE}"));
    }
    Ok(())
}

fn ocr_pdf_to_file(
    path: &Path,
    output: &Path,
    max_pages: usize,
) -> Result<serde_json::Value, String> {
    let extraction = crate::document_extract::extract_pdf_ocr_with_backend(
        &path.to_string_lossy(),
        Some(max_pages),
    )?;
    ocr_report(path, output, extraction)
}

/// Save the recognized text (atomically, so a failed write never truncates
/// an earlier file) and describe it. Separate from the extraction so the
/// write is testable without an OCR engine.
fn ocr_report(
    path: &Path,
    output: &Path,
    extraction: crate::document_extract::PdfTextFallback,
) -> Result<serde_json::Value, String> {
    let text = extraction.text;
    crate::utils::write_file_atomically(output, text.as_bytes())?;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "status": "ok",
        "backend": extraction.backend,
        "pagesAttempted": extraction.pages,
        "ocrConfidence": extraction.ocr_confidence,
        "charCount": text.chars().count(),
        "outputPath": output.to_string_lossy(),
        "text": text
    }))
}

#[cfg(test)]
mod release_safety_tests {
    use super::*;

    #[test]
    fn manifest_publication_declares_writes_and_is_denied_in_plan_mode() {
        let tool = PdfExportTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let input = serde_json::json!({"action":"publish_manifest", "manifestPath":"manifest.json", "batch":[{"clientId":"one","path":"a.pdf","expectedText":["Account A"]}]});
        let intent = tool.intent(&input);
        assert_eq!(intent.category, ToolCategory::Write);
        assert!(intent
            .paths
            .iter()
            .any(|path| path.path == "manifest.json" && path.operation == FileOperation::Write));
        assert!(intent
            .paths
            .iter()
            .any(|path| path.path == "a.pdf" && path.operation == FileOperation::Read));
        let gate = super::super::tool_gate::ToolGate::for_test(
            super::super::config::AgentConfig {
                permission_mode: Some(super::super::types::PermissionMode::Plan),
                ..Default::default()
            },
            "pdf-manifest-test".into(),
            Vec::new(),
            None,
            None,
        );
        assert!(matches!(
            gate.decision(&tool, &input, &intent),
            super::super::tool_gate::ToolGateDecision::Denied(_)
        ));
    }

    #[test]
    fn renderer_readiness_is_a_non_downloading_action() {
        let (_, parsed) =
            parse_pdf_export_input(&serde_json::json!({"action":"runtime_info"})).unwrap();
        let tool = PdfExportTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        assert_eq!(tool.intent(&parsed).category, ToolCategory::Read);
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tool.execute(parsed));
        assert!(result.success, "{result:?}");
        let value: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(value["downloadRequested"], false);
        assert!(value["chromium"]["state"].is_string());
        assert_eq!(value["nativePdf"]["state"], "not_probed");
    }

    #[test]
    fn failed_batch_is_a_failed_tool_action_and_preserves_its_report() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.pdf"), b"not a PDF").unwrap();
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(dir.path().to_path_buf());
        let tool = PdfExportTool::with_cwd(
            Arc::new(Mutex::new(sandbox)),
            Some(dir.path().to_string_lossy().into_owned()),
        );
        let result = tokio::runtime::Runtime::new().unwrap().block_on(tool.execute(serde_json::json!({
            "action":"publish_manifest", "manifestPath":"manifest.json", "batch":[{"clientId":"one","path":"bad.pdf","expectedText":["Account A"]}]
        })));
        assert!(!result.success);
        let value: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(value["published"], false);
        assert_eq!(value["verification"]["ok"], false);
        assert!(!dir.path().join("manifest.json").exists());
    }

    /// `pdf_export` carries only what the canonical catalog cannot express,
    /// and no alias of `pdf_edit`: every action that edits an existing PDF
    /// is refused by name with a pointer to the canonical tools.
    #[test]
    fn pdf_export_refuses_every_retired_edit_and_read_action() {
        let known: Vec<&str> = PDF_EXPORT_ACTIONS
            .iter()
            .map(|(name, _, _)| *name)
            .collect();
        assert_eq!(
            known,
            [
                "runtime_info",
                "publish_manifest",
                "ocr",
                "create_pdf_from_html",
                "create_text_pdf",
                "split",
                "merge",
                "extract_image"
            ]
        );
        let tool = PdfExportTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let schema = tool.parameters_schema();
        let listed: Vec<&str> = schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        let mut sorted_known = known.clone();
        sorted_known.sort_unstable();
        let mut sorted_listed = listed.clone();
        sorted_listed.sort_unstable();
        assert_eq!(sorted_listed, sorted_known, "schema and parser disagree");
        for retired in [
            "apply",
            "fill_form",
            "overlay",
            "annotate",
            "rotate",
            "inspect",
            "extract_text",
            "inspect_forms",
            "page_geometry",
            "inspect_annotations",
            "inspect_images",
        ] {
            let error = parse_pdf_export_input(
                &serde_json::json!({"action": retired, "path": "a.pdf", "outputPath": "b.pdf"}),
            )
            .unwrap_err();
            assert!(
                error.contains(&format!("Unsupported pdf_export action '{retired}'"))
                    && error.contains("apply_pdf_edits"),
                "{retired}: {error}"
            );
        }
        // No default action: an empty call is refused, not read as inspect.
        assert!(parse_pdf_export_input(&serde_json::json!({"path": "a.pdf"})).is_err());
        // OCR into the reply is inspect_pdf's; this tool only writes a file.
        let error =
            parse_pdf_export_input(&serde_json::json!({"action": "ocr", "path": "scan.pdf"}))
                .unwrap_err();
        assert!(error.contains("Missing 'outputPath'"), "{error}");
    }

    /// INTENT LOCK: every action's own example declares each path its
    /// required fields name, with the operation the action performs on it,
    /// so the sandbox and approval gate see every file before it is touched.
    /// The intent reads the RAW call, as the loop hands it over before
    /// `execute` folds aliases, so each example is also sent with every key
    /// (the action's included) under each alias spelling `execute` accepts:
    /// an aliased path the intent missed would skip the gate's prompt.
    /// Derived from `PDF_EXPORT_ACTIONS` and `PDF_FIELD_ALIASES`: a new
    /// action whose intent arm is missing (the wildcard declares no path),
    /// a new alias the intent does not fold, and a new required field nobody
    /// classified each fail here.
    #[test]
    fn every_action_declares_the_paths_its_required_fields_name() {
        let tool = PdfExportTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        for (name, required, example) in PDF_EXPORT_ACTIONS {
            let raw: serde_json::Value = serde_json::from_str(example).unwrap();
            let (_, parsed) = parse_pdf_export_input(&raw).unwrap();
            let mut spellings = vec![raw.clone()];
            for (canonical, aliases) in PDF_FIELD_ALIASES {
                let Some(value) = raw.get(*canonical) else {
                    continue;
                };
                for alias in *aliases {
                    let mut spelled = raw.clone();
                    let object = spelled.as_object_mut().unwrap();
                    object.remove(*canonical);
                    object.insert((*alias).to_string(), value.clone());
                    // `execute` accepts it, so the gate must see its paths.
                    assert!(
                        parse_pdf_export_input(&spelled).is_ok(),
                        "{name} refuses {spelled}"
                    );
                    spellings.push(spelled);
                }
            }
            for spelled in &spellings {
                assert_declares_required_paths(&tool, name, required, &parsed, spelled);
            }
        }
    }

    /// LABEL LOCK: Workroom labels a pdf_export call from the RAW call the
    /// model sent, by its action and output, so `pdfExportLabel` must read
    /// every alias `execute` folds for them; one it missed labels
    /// `{op:'split'}` as a create. Derived from `PDF_FIELD_ALIASES`.
    #[test]
    fn workroom_label_reads_every_action_and_output_alias() {
        let source = include_str!("../../../src/lib/workroom/runEventPresentation.ts");
        let start = source
            .find("function pdfExportLabel(")
            .expect("runEventPresentation.ts defines pdfExportLabel");
        let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
        for canonical in ["action", "outputPath"] {
            let aliases =
                super::super::office_support::input_field_aliases(PDF_EXPORT_TOOL, canonical);
            assert!(!aliases.is_empty(), "{canonical} has no aliases to lock");
            for key in std::iter::once(&canonical).chain(aliases) {
                assert!(
                    body.contains(&format!("'{key}'")),
                    "pdfExportLabel does not read '{key}' ({canonical})"
                );
            }
        }
    }

    /// The INTENT LOCK's check of one raw call: `parsed` is the same call
    /// as `execute` reads it, which names the paths `raw`'s intent must
    /// declare.
    fn assert_declares_required_paths(
        tool: &PdfExportTool,
        name: &str,
        required: &[&str],
        parsed: &serde_json::Value,
        raw: &serde_json::Value,
    ) {
        let intent = tool.intent(raw);
        let category = if name == "runtime_info" {
            ToolCategory::Read
        } else {
            ToolCategory::Write
        };
        assert_eq!(intent.category, category, "{name}: {raw}");
        let declared = intent
            .paths
            .iter()
            .map(|path| (path.path.clone(), path.operation))
            .collect::<Vec<_>>();
        for field in required {
            let strings = |value: &serde_json::Value| match value {
                serde_json::Value::Array(items) => items
                    .iter()
                    .map(|item| item.as_str().unwrap().to_string())
                    .collect::<Vec<_>>(),
                value => vec![value.as_str().unwrap().to_string()],
            };
            let expected = match *field {
                "path" | "paths" => strings(&parsed[field])
                    .into_iter()
                    .map(|path| (path, FileOperation::Read))
                    .collect::<Vec<_>>(),
                "outputPath" | "outputDir" | "manifestPath" => {
                    vec![(
                        parsed[field].as_str().unwrap().to_string(),
                        FileOperation::Write,
                    )]
                }
                "batch" => parsed["batch"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|member| (strings(&member["path"])[0].clone(), FileOperation::Read))
                    .collect(),
                // Fields that name no file.
                "html" | "page" | "index" => continue,
                other => panic!("{name}: classify required field '{other}' here"),
            };
            assert!(!expected.is_empty(), "{name}.{field}");
            for path in expected {
                assert!(
                    declared.contains(&path),
                    "{name} does not declare {path:?} from '{field}' of {raw}: {declared:?}"
                );
            }
        }
    }

    /// OCR is capability-gated: without an engine it is refused before any
    /// page is rendered and nothing is written, and runtime_info says so.
    #[tokio::test]
    async fn ocr_without_an_engine_is_refused_before_reading_and_readiness_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("scan.pdf");
        crate::document_extract::create_text_pdf(&source, "Scan", "Invoice 42").unwrap();
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        for ocr in [false, true] {
            let tool = PdfExportTool::with_cwd(sandbox.clone(), None).with_ocr(ocr);
            let ready = tool
                .execute(serde_json::json!({"action": "runtime_info"}))
                .await;
            let ready: serde_json::Value =
                serde_json::from_str(ready.output.as_deref().unwrap()).unwrap();
            assert_eq!(ready["ocr"]["available"], ocr, "{ready}");
        }
        let output = dir.path().join("scan.txt");
        let refused = PdfExportTool::with_cwd(sandbox, None)
            .with_ocr(false)
            .execute(serde_json::json!({"action": "ocr", "path": source, "outputPath": output}))
            .await;
        let error = refused.error.unwrap_or_default();
        assert!(
            error.contains("ocr is unavailable on this machine"),
            "{error}"
        );
        assert!(!output.exists());
    }

    /// extract_image saves the listed image as a new PNG at its stored size,
    /// discloses whether its mask came along, and never replaces a file.
    #[tokio::test]
    async fn extract_image_writes_the_listed_image_as_a_new_png_only() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("scan.pdf");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/image-only.pdf"),
            &source,
        )
        .unwrap();
        let listed = match crate::glass_pdf::PdfDocument::open(std::fs::read(&source).unwrap()) {
            Ok(document) => document.images(1).unwrap(),
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping extract_image: {error}");
                return;
            }
            Err(error) => panic!("{error}"),
        };
        assert!(!listed.is_empty());
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let tool = PdfExportTool::with_cwd(sandbox, Some(dir.path().to_string_lossy().into()));
        let call = |index: usize, output: &str| {
            serde_json::json!({"action": "extract_image", "path": "scan.pdf", "page": "1",
                "index": index, "outputPath": output})
        };
        let result = tool.execute(call(0, "art/logo.png")).await;
        assert!(result.success, "{result:?}");
        let report: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let png = std::fs::read(dir.path().join("art/logo.png")).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(report["byte_size"], png.len());
        assert_eq!(report["width_px"], listed[0].width_px, "{report}");
        assert_eq!(report["height_px"], listed[0].height_px, "{report}");
        assert_eq!(
            report["extract_keeps_mask"], listed[0].extract_keeps_mask,
            "{report}"
        );
        assert_eq!(report["source_unchanged"], true);
        // The size is the stored image's: read it from the PNG's IHDR.
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert_eq!((width, height), (listed[0].width_px, listed[0].height_px));

        // A taken name is refused, not replaced.
        std::fs::write(dir.path().join("taken.png"), b"keep").unwrap();
        let refused = tool.execute(call(0, "taken.png")).await;
        let error = refused.error.unwrap_or_default();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(
            std::fs::read(dir.path().join("taken.png")).unwrap(),
            b"keep"
        );
        // An index the page does not draw names the page's count.
        let refused = tool.execute(call(listed.len(), "missing.png")).await;
        let error = refused.error.unwrap_or_default();
        assert!(error.contains("out of range"), "{error}");
        assert!(!dir.path().join("missing.png").exists());
        // Only a PNG, so never the source PDF under any spelling.
        let error = parse_pdf_export_input(&call(0, "scan.pdf")).unwrap_err();
        assert!(error.contains("must end in .png"), "{error}");
    }

    #[tokio::test]
    async fn merge_reports_its_drops_and_split_writes_new_pages() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("three.pdf");
        let body = (1..=100)
            .map(|line| format!("Line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        crate::document_extract::create_text_pdf(&source, "Three pages", &body).unwrap();
        match crate::glass_pdf::PdfDocument::open(std::fs::read(&source).unwrap()) {
            Ok(document) => assert_eq!(document.page_count(), 3),
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping merge and split: {error}");
                return;
            }
            Err(error) => panic!("{error}"),
        }
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let tool = PdfExportTool::with_cwd(sandbox, None);
        let merged = dir.path().join("merged.pdf");
        let result = tool
            .execute(serde_json::json!({
                "action": "merge", "paths": [source, source], "outputPath": merged
            }))
            .await;
        assert!(result.success, "{result:?}");
        let report: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        // One copy of each fact: the assembly report is flattened in.
        assert!(report.get("assembly").is_none(), "{report}");
        assert_eq!(report["page_count"], 6, "{report}");
        assert_eq!(report["inputs"], 2, "{report}");
        assert_eq!(report["form_fields_after"], 0, "{report}");
        assert_eq!(report["internal_links_before"], 0, "{report}");
        assert_eq!(report["custom_page_labels_after"], 0, "{report}");
        assert!(
            report["output_revision"]["content_hash"].is_string(),
            "{report}"
        );

        let pages = dir.path().join("pages");
        let result = tool
            .execute(serde_json::json!({"action": "split", "path": source, "outputDir": pages}))
            .await;
        assert!(result.success, "{result:?}");
        assert_eq!(listing(&pages), ["page-1.pdf", "page-2.pdf", "page-3.pdf"]);
        // Split reports what its copies dropped the same way, flattened in.
        let report: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(report["parts"], 3, "{report}");
        assert_eq!(report["internal_links_after"], 0, "{report}");
        assert!(
            report["note"].as_str().unwrap().contains("AcroForm"),
            "{report}"
        );
        // split writes new files only: a second run refuses the taken names.
        let again = tool
            .execute(serde_json::json!({"action": "split", "path": source, "outputDir": pages}))
            .await;
        assert!(!again.success, "{again:?}");
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    /// The source is not a PDF, so any extraction fails with its own error:
    /// seeing the refusal proves it ran before extraction, with no OCR engine.
    #[tokio::test]
    async fn source_never_overwritten_by_ocr_under_any_output_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("scan.pdf");
        std::fs::write(&source, b"not a PDF: every OCR backend rejects it").unwrap();
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(dir.path().to_path_buf());
        // An engine is assumed, so these path refusals run on a machine
        // without one too (the capability gate has its own test).
        let tool = PdfExportTool::with_cwd(
            Arc::new(Mutex::new(sandbox)),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .with_ocr(true);
        let overwrite = "outputPath resolves to the source PDF; choose a new .txt or .md";
        #[allow(unused_mut)]
        let mut refused = vec![
            ("scan.pdf", overwrite),
            ("./scan.pdf", overwrite),
            ("notes.PDF", "ocr writes plain text, not a PDF"),
        ];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&source, dir.path().join("notes.txt")).unwrap();
            refused.push(("notes.txt", overwrite));
            // x/l -> y: the write creates y/missing, then `..` pops y, so
            // this names scan.pdf although a lexical pass reads x/scan.pdf.
            std::fs::create_dir_all(dir.path().join("x")).unwrap();
            std::fs::create_dir_all(dir.path().join("y")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("y"), dir.path().join("x/l")).unwrap();
            refused.push(("x/l/missing/../../scan.pdf", overwrite));
        }
        let files = listing(dir.path());
        for (output, refusal) in refused {
            let result = tool
                .execute(
                    serde_json::json!({"action": "ocr", "path": "scan.pdf", "outputPath": output}),
                )
                .await;
            let error = result.error.unwrap_or_default();
            assert!(
                !result.success && error.contains(refusal),
                "{output}: {error}"
            );
            assert_eq!(
                std::fs::read(&source).unwrap(),
                b"not a PDF: every OCR backend rejects it"
            );
            assert_eq!(listing(dir.path()), files, "{output}");
            #[cfg(unix)]
            assert!(listing(&dir.path().join("y")).is_empty(), "{output}");
        }
        // Control: an allowed output does reach extraction, which fails here.
        let result = tool
            .execute(
                serde_json::json!({"action": "ocr", "path": "scan.pdf", "outputPath": "notes.md"}),
            )
            .await;
        let error = result.error.unwrap_or_default();
        assert!(error.contains("Could not OCR PDF"), "{error}");
        assert!(!dir.path().join("notes.md").exists());
        // A missing source is a read error, not an overwrite refusal.
        let result = tool
            .execute(
                serde_json::json!({"action": "ocr", "path": "absent.pdf", "outputPath": "notes.md"}),
            )
            .await;
        let error = result.error.unwrap_or_default();
        assert!(error.starts_with("Could not read "), "{error}");
        assert!(error.contains("absent.pdf"), "{error}");
        assert!(!dir.path().join("notes.md").exists());
    }

    /// The text write, on a stubbed extraction (no Tesseract): it replaces an
    /// earlier file through a sibling temp file and a rename, never
    /// truncating in place, so a hard link to the earlier file keeps its bytes.
    #[test]
    fn source_never_overwritten_by_ocr_and_its_text_is_written_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("notes.txt");
        std::fs::write(&output, "earlier text").unwrap();
        std::fs::hard_link(&output, dir.path().join("alias.txt")).unwrap();
        let extraction = crate::document_extract::PdfTextFallback {
            text: "Recognized text".to_string(),
            backend: "stub",
            pages: Some(1),
            ocr_confidence: None,
            page_spans: Vec::new(),
        };
        let report = ocr_report(&dir.path().join("scan.pdf"), &output, extraction).unwrap();
        assert_eq!(report["charCount"], 15);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "Recognized text");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("alias.txt")).unwrap(),
            "earlier text"
        );
        assert_eq!(listing(dir.path()), ["alias.txt", "notes.txt"]);
    }

    /// The run's Stop reaches GlassPDF: with the cancel flag raised, the
    /// 120-page `long.pdf` is neither split nor merged and nothing is
    /// written; the same calls on an unraised flag succeed. The flag is the
    /// one `agent_stop` sets (`ToolBuildContext::cancel_flag`), bound by
    /// `stopped_by` as the registry binds it.
    #[tokio::test]
    async fn a_raised_run_stop_ends_split_and_merge_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/long.pdf");
        std::fs::copy(&fixture, dir.path().join("long.pdf")).unwrap();
        if let Err(error) = crate::glass_pdf::PdfDocument::open(std::fs::read(&fixture).unwrap()) {
            assert!(error.is_backend_unavailable(), "{error}");
            eprintln!("Skipping run-stop wiring: PDFium unavailable: {error}");
            return;
        }
        let sandbox = || {
            let mut sandbox = FileSandbox::new();
            sandbox.add_allowed_dir(dir.path().to_path_buf());
            Arc::new(Mutex::new(sandbox))
        };
        let cwd = Some(dir.path().to_string_lossy().into_owned());
        for raised in [true, false] {
            let flag = Arc::new(AtomicBool::new(raised));
            let tool = PdfExportTool::with_cwd(sandbox(), cwd.clone()).stopped_by(Some(&flag));
            let results = [
                (
                    "merge",
                    tool.execute(serde_json::json!({
                        "action": "merge", "paths": ["long.pdf", "long.pdf"], "outputPath": "merged.pdf"
                    }))
                    .await,
                ),
                (
                    "split",
                    tool.execute(serde_json::json!({
                        "action": "split", "path": "long.pdf", "outputDir": "pages"
                    }))
                    .await,
                ),
            ];
            for (what, result) in results {
                let error = result.error.clone().unwrap_or_default();
                if raised {
                    assert!(!result.success, "{what} ran past a raised Stop");
                    assert!(
                        error.contains("cancelled") || error.contains("stopped"),
                        "{what}: {error}"
                    );
                } else {
                    assert!(result.success, "{what}: {error}");
                }
            }
            assert_eq!(
                dir.path().join("merged.pdf").exists(),
                !raised,
                "a stopped merge writes nothing"
            );
            assert_eq!(
                dir.path().join("pages").join("page-1.pdf").exists(),
                !raised,
                "a stopped split writes nothing"
            );
        }
    }

    /// Set in the child `inspect_reports_glasspdf_facts_and_labels_the_byte_scan`
    /// starts with PDFium switched off.
    const INSPECT_BYTE_SCAN_CHILD: &str = "GLASSWORK_INSPECT_BYTE_SCAN_CHILD";
    const BYTE_SCAN_CHECKED: &str = "BYTE SCAN CHECKED";

    /// `inspect` reads encryption, permissions and the page count from
    /// GlassPDF and reports a file it will not open by the failure's kind,
    /// with no byte hints. The byte scan runs only when the PDFium library is
    /// missing, and says so: that half runs in a child process with
    /// `GLASSPDF_DISABLE_PDFIUM=1`, because the switch is process-wide and
    /// would fail every other test's PDFium call for as long as it was set.
    #[test]
    fn inspect_reports_glasspdf_facts_and_labels_the_byte_scan() {
        let fixture = |name: &str| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/pdf/generated")
                .join(name)
        };
        let hooks = crate::glass_pdf::hooks_for(None);
        if std::env::var(INSPECT_BYTE_SCAN_CHILD).as_deref() == Ok("1") {
            let scanned =
                inspect_pdf_summary(&fixture("encrypted-owner-only.pdf"), &hooks).unwrap();
            assert_eq!(
                scanned["pageCountSource"], "byte-scan (PDFium library unavailable)",
                "{scanned}"
            );
            assert_eq!(scanned["openFailure"]["kind"], "backend_unavailable");
            assert_eq!(scanned["readerAvailable"], false);
            assert_eq!(scanned["pageCount"], 1);
            assert_eq!(scanned["encryptedHint"], true);
            assert_eq!(scanned["formHint"], false);
            println!("{BYTE_SCAN_CHECKED}");
            return;
        }

        let probe = std::fs::read(fixture("linked-annotated.pdf")).unwrap();
        match crate::glass_pdf::PdfDocument::open(probe) {
            Err(error) => {
                assert!(error.is_backend_unavailable(), "{error}");
                eprintln!("Skipping inspect's PDFium half: PDFium unavailable: {error}");
            }
            Ok(_) => {
                let owner_only =
                    inspect_pdf_summary(&fixture("encrypted-owner-only.pdf"), &hooks).unwrap();
                assert_eq!(owner_only["pageCountSource"], "pdfium", "{owner_only}");
                assert_eq!(owner_only["pageCount"], 1);
                assert_eq!(owner_only["encrypted"], true);
                assert_eq!(
                    owner_only["readerDescriptor"]["permissions"]["print"],
                    false
                );
                assert_eq!(
                    owner_only["readerDescriptor"]["permissions"]["extract"],
                    true
                );
                assert_eq!(owner_only["flatForm"], true);

                let plain = inspect_pdf_summary(&fixture("linked-annotated.pdf"), &hooks).unwrap();
                assert_eq!(plain["encrypted"], false, "{plain}");

                let locked = inspect_pdf_summary(&fixture("encrypted-user.pdf"), &hooks).unwrap();
                assert_eq!(
                    locked["openFailure"]["kind"], "password_required",
                    "{locked}"
                );
                assert!(locked["pageCount"].is_null(), "{locked}");
                assert_eq!(locked["readerAvailable"], false);

                let dir = tempfile::tempdir().unwrap();
                let junk = dir.path().join("junk.pdf");
                std::fs::write(&junk, b"%PDF-1.4\nnot a pdf at all\n".repeat(64)).unwrap();
                let damaged = inspect_pdf_summary(&junk, &hooks).unwrap();
                assert_eq!(damaged["openFailure"]["kind"], "malformed", "{damaged}");

                for (name, value) in [
                    ("owner-only", &owner_only),
                    ("locked", &locked),
                    ("junk", &damaged),
                ] {
                    for guess in ["encryptedHint", "formHint", "pageCountSource"] {
                        if guess == "pageCountSource" && name == "owner-only" {
                            continue;
                        }
                        assert!(
                            value.get(guess).is_none(),
                            "{name} carries {guess}: {value}"
                        );
                    }
                }
            }
        }

        let test = "agent::pdf_tools::release_safety_tests::inspect_reports_glasspdf_facts_and_labels_the_byte_scan";
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture", "--test-threads=1"])
            .env(INSPECT_BYTE_SCAN_CHILD, "1")
            .env("GLASSPDF_DISABLE_PDFIUM", "1")
            .output()
            .unwrap();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && printed.contains(BYTE_SCAN_CHECKED),
            "the byte-scan child failed or checked nothing:\n{printed}"
        );
    }
}

#[cfg(test)]
mod html_asset_tests {
    use super::html_export_gate::HtmlTextMode;
    use super::*;

    fn context(path: &Path) -> OfficeToolContext {
        let mut sandbox = FileSandbox::new();
        sandbox.add_allowed_dir(path.to_path_buf());
        OfficeToolContext::new(
            Arc::new(Mutex::new(sandbox)),
            Some(path.to_string_lossy().into()),
        )
    }

    #[test]
    fn local_assets_embed_valid_html_and_css_references_with_prefix_names() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
            .save(dir.path().join("hero.png"))
            .unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 255]))
            .save(dir.path().join("hero2.png"))
            .unwrap();
        let assets = serde_json::json!([{"name":"hero", "path":"hero.png"}, {"name":"hero2", "path":"hero2.png"}]);
        let embedded = embed_local_html_assets(
            &context(dir.path()),
            r#"<style>.a{background:url( asset:hero )}.b{background:URL( asset:hero2 )}.c{background:url('asset:hero2')}.d{background:url("asset:hero")}</style><img src=asset:hero alt=x><img src="asset:hero2"><img src='asset:hero'>"#,
            Some(&assets),
        )
        .unwrap();
        let uri = |file| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD
                    .encode(std::fs::read(dir.path().join(file)).unwrap())
            )
        };
        assert_eq!(
            embedded,
            format!(
                r#"<style>.a{{background:url( {0} )}}.b{{background:URL( {1} )}}.c{{background:url('{1}')}}.d{{background:url("{0}")}}</style><img src={0} alt=x><img src="{1}"><img src='{0}'>"#,
                uri("hero.png"),
                uri("hero2.png")
            )
        );
        let tool = PdfExportTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
        let intent = tool.intent(&serde_json::json!({"action":"create_pdf_from_html", "outputPath":"out.pdf", "assets":assets}));
        assert!(intent
            .paths
            .iter()
            .any(|path| path.path == "hero.png" && path.operation == FileOperation::Read));
        assert!(intent
            .paths
            .iter()
            .any(|path| path.path == "out.pdf" && path.operation == FileOperation::Write));
    }

    #[test]
    fn local_assets_embed_comma_adjacent_css_urls_independently() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
            .save(dir.path().join("hero.png"))
            .unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 255]))
            .save(dir.path().join("hero2.png"))
            .unwrap();
        let assets = serde_json::json!([
            {"name":"hero", "path":"hero.png"},
            {"name":"hero2", "path":"hero2.png"}
        ]);
        let html = r#"<style>.a{background:url(asset:hero),url(asset:hero2)}</style><div style="background:url(asset:hero),url(asset:hero2)"></div>"#;
        let embedded = embed_local_html_assets(&context(dir.path()), html, Some(&assets)).unwrap();
        let uri = |file| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD
                    .encode(std::fs::read(dir.path().join(file)).unwrap())
            )
        };
        assert_eq!(
            embedded,
            format!(
                r#"<style>.a{{background:url({0}),url({1})}}</style><div style="background:url({0}),url({1})"></div>"#,
                uri("hero.png"),
                uri("hero2.png")
            )
        );
    }

    #[test]
    fn local_assets_reject_complete_invalid_references_in_html_and_css() {
        let dir = tempfile::tempdir().unwrap();
        let assets = serde_json::json!([{"name":"rolling_10y", "path":"unused.png"}]);
        for html in [
            r#"<img src="asset:rolling_10y.png">"#,
            r#"<style>body{background:url('asset:rolling_10y.png')}</style>"#,
        ] {
            let error =
                embed_local_html_assets(&context(dir.path()), html, Some(&assets)).unwrap_err();
            assert!(error.contains("'asset:rolling_10y.png'"), "{error}");
            assert!(
                error.contains(
                    "Declared asset 'rolling_10y' must be referenced exactly as 'asset:rolling_10y'"
                ),
                "{error}"
            );
            assert!(
                error.contains("Accepted syntax is 'asset:<name>'"),
                "{error}"
            );
        }
    }

    #[test]
    fn local_assets_reject_complete_unquoted_html_reference() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
            .save(dir.path().join("hero.png"))
            .unwrap();
        let assets = serde_json::json!([{"name":"hero", "path":"hero.png"}]);
        for (html, reference) in [
            (r#"<img src=asset:hero(1).png>"#, "asset:hero(1).png"),
            (r#"<img src=asset:hero)1.png>"#, "asset:hero)1.png"),
            (r#"<img src=" asset:hero(1).png">"#, "asset:hero(1).png"),
        ] {
            let error =
                embed_local_html_assets(&context(dir.path()), html, Some(&assets)).unwrap_err();
            assert!(error.contains(&format!("'{reference}'")), "{error}");
            assert!(
                error.contains("Declared asset 'hero' must be referenced exactly as 'asset:hero'"),
                "{error}"
            );
        }
    }

    #[test]
    fn local_assets_reject_complete_quoted_references() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
            .save(dir.path().join("hero.png"))
            .unwrap();
        let assets = serde_json::json!([{"name":"hero", "path":"hero.png"}]);
        for (html, reference) in [
            (r#"<img src="asset:hero(1).png">"#, "asset:hero(1).png"),
            (
                r#"<style>body{background:url('asset:hero(1).png')}</style>"#,
                "asset:hero(1).png",
            ),
            (r#"<img src="asset:hero extra">"#, "asset:hero extra"),
        ] {
            let error =
                embed_local_html_assets(&context(dir.path()), html, Some(&assets)).unwrap_err();
            assert!(error.contains(&format!("'{reference}'")), "{error}");
            assert!(
                error.contains("Declared asset 'hero' must be referenced exactly as 'asset:hero'"),
                "{error}"
            );
        }
    }

    #[test]
    fn local_assets_reject_complete_suffix_references() {
        let dir = tempfile::tempdir().unwrap();
        let assets = serde_json::json!([{"name":"hero", "path":"unused.png"}]);
        for (html, reference) in [
            (r#"<img src=asset:hero.png>"#, "asset:hero.png"),
            (
                r#"<style>.a{background:url(asset:hero?v=1)}</style>"#,
                "asset:hero?v=1",
            ),
            (r#"<img src='asset:hero#cover'>"#, "asset:hero#cover"),
            (
                r#"<style>.a{background:url("asset:hero/icons")}</style>"#,
                "asset:hero/icons",
            ),
        ] {
            let error =
                embed_local_html_assets(&context(dir.path()), html, Some(&assets)).unwrap_err();
            assert!(error.contains(&format!("'{reference}'")), "{error}");
            assert!(
                error.contains("Declared asset 'hero' must be referenced exactly as 'asset:hero'"),
                "{error}"
            );
        }
    }

    #[test]
    fn local_assets_reject_empty_names_in_html_and_css() {
        let dir = tempfile::tempdir().unwrap();
        for html in [
            r#"<img src="asset:">"#,
            r#"<img src=asset:>"#,
            r#"<style>.a{background:url('asset:')}</style>"#,
            r#"<style>.a{background:url(asset:)}</style>"#,
        ] {
            let error = embed_local_html_assets(&context(dir.path()), html, None).unwrap_err();
            assert!(
                error.contains("Invalid HTML asset reference 'asset:'"),
                "{error}"
            );
            assert!(
                error.contains("Accepted syntax is 'asset:<name>'"),
                "{error}"
            );
        }
    }

    #[test]
    fn local_assets_reject_unknown_complete_reference() {
        let dir = tempfile::tempdir().unwrap();
        let error =
            embed_local_html_assets(&context(dir.path()), "<img src='asset:missing'>", None)
                .unwrap_err();
        assert!(
            error.contains("Undeclared HTML asset reference 'asset:missing'"),
            "{error}"
        );
        assert!(
            error.contains("reference it exactly as 'asset:missing'"),
            "{error}"
        );
    }

    #[test]
    fn local_assets_reject_invalid_and_blocked_files() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        std::fs::write(dir.path().join("fake.png"), "not an image").unwrap();
        let fake = serde_json::json!([{"name":"hero", "path":"fake.png"}]);
        assert!(embed_local_html_assets(&context, "asset:hero", Some(&fake))
            .unwrap_err()
            .contains("PNG or JPEG"));
        let blocked =
            serde_json::json!([{"name":"secret", "path": dir.path().join(".ssh/id_rsa")}]);
        assert!(
            embed_local_html_assets(&context, "asset:secret", Some(&blocked))
                .unwrap_err()
                .contains("Access denied")
        );
        assert!(html_assets(Some(
            &serde_json::json!([{"name":"hero", "path":"a"}, {"name":"hero", "path":"b"}])
        ))
        .is_err());
        assert!(HtmlTextPolicy::from_input(&serde_json::json!({"textMode":"anything"})).is_err());
    }

    #[test]
    fn image_mode_needs_no_fake_text_and_failed_print_keeps_existing_output() {
        let dir = tempfile::tempdir().unwrap();
        // Two colours: a full-bleed image of one flat colour shows nothing,
        // and the gate refuses that page as blank in every mode.
        image::RgbImage::from_fn(32, 32, |x, _| {
            image::Rgb(if x < 16 { [255, 0, 0] } else { [0, 0, 255] })
        })
        .save(dir.path().join("hero.png"))
        .unwrap();
        let assets = serde_json::json!([{"name":"hero", "path":"hero.png"}]);
        let html = embed_local_html_assets(&context(dir.path()),
            r#"<!doctype html><html><head><style>@page{size:200px 200px;margin:0}body{margin:0}img{display:block;width:200px;height:200px}</style></head><body><img src="asset:hero"></body></html>"#, Some(&assets)).unwrap();
        // display:block: an inline image sits on a text baseline, and the
        // few pixels under it spilled onto a blank second page, which this
        // test printed unnoticed until the per-page text gate counted it.
        let output = dir.path().join("image.pdf");
        let image = HtmlTextPolicy {
            mode: HtmlTextMode::Image,
            image_pages: Vec::new(),
        };
        let result = match create_pdf_from_html_with_mode(
            &output,
            &html,
            &image,
            &crate::glass_pdf::hooks_for(None),
        ) {
            Ok(result) => result,
            Err(error) if error.contains("pinned Chromium, which is not ready") => {
                crate::headless::test_support::skip_without_chromium(
                    "image_mode_needs_no_fake_text_and_failed_print_keeps_existing_output",
                    &error,
                );
                return;
            }
            Err(error) => panic!("{error}"),
        };
        assert_eq!(result["textMode"], "image");
        assert_eq!(result["assetsDecoded"], true);
        assert_eq!(result["visualCorrectness"], "not_checked");
        if result.get("textChars").is_some() {
            assert_eq!(result["textChars"], 0);
            assert_eq!(result["selectableTextAvailable"], false);
            assert_eq!(result["pagesWithoutText"], serde_json::json!([1]));
            assert!(create_pdf_from_html_with_mode(
                &dir.path().join("selectable.pdf"),
                &html,
                &HtmlTextPolicy::default(),
                &crate::glass_pdf::hooks_for(None)
            )
            .unwrap_err()
            .contains("page(s) 1 of 1 show something but have no selectable text"));
            assert!(!dir.path().join("selectable.pdf").exists());
            // Declared artwork keeps a selectable document's image page.
            let declared = create_pdf_from_html_with_mode(
                &dir.path().join("declared.pdf"),
                &html,
                &HtmlTextPolicy {
                    mode: HtmlTextMode::Selectable,
                    image_pages: vec![1],
                },
                &crate::glass_pdf::hooks_for(None),
            )
            .unwrap();
            assert_eq!(declared["textMode"], "selectable");
            assert_eq!(declared["pagesWithoutText"], serde_json::json!([1]));
            assert!(dir.path().join("declared.pdf").exists());
        } else {
            // The census needs PDFium; only its absence may skip the refusal.
            let error = result["verification"].as_str().unwrap_or_default();
            assert!(
                crate::document_extract::pdfium_unavailable(error),
                "{result}"
            );
            eprintln!("Skipping the selectable-text refusal: {error}");
        }
        let before = std::fs::read(&output).unwrap();
        let error = create_pdf_from_html_with_mode(
            &output,
            "<p>Visible text</p><img src='file:///missing.png'>",
            &image,
            &crate::glass_pdf::hooks_for(None),
        )
        .unwrap_err();
        assert!(error.contains("Unsupported image asset"), "{error}");
        assert_eq!(std::fs::read(&output).unwrap(), before);
    }

    /// A trailing page break prints a blank second page through the real
    /// Chromium. Neither declaring it nor image mode keeps it, and a refused
    /// print writes nothing.
    #[test]
    fn a_blank_overflow_page_is_refused_in_every_mode() {
        let dir = tempfile::tempdir().unwrap();
        let html = "<!doctype html><html><head><style>@page{size:Letter;margin:0.5in}</style>\
                    </head><body><p>Only text</p><div style='break-before:page'></div></body></html>";
        let output = dir.path().join("blank.pdf");
        for policy in [
            HtmlTextPolicy::default(),
            HtmlTextPolicy {
                mode: HtmlTextMode::Selectable,
                image_pages: vec![2],
            },
            HtmlTextPolicy {
                mode: HtmlTextMode::Image,
                image_pages: Vec::new(),
            },
        ] {
            match create_pdf_from_html_with_mode(
                &output,
                html,
                &policy,
                &crate::glass_pdf::hooks_for(None),
            ) {
                Err(error) if error.contains("pinned Chromium, which is not ready") => {
                    crate::headless::test_support::skip_without_chromium(
                        "a_blank_overflow_page_is_refused_in_every_mode",
                        &error,
                    );
                    return;
                }
                Err(error) => assert!(
                    error.contains("page(s) 2 of 2 are blank") && !error.contains("imagePages:[2]"),
                    "{policy:?}: {error}"
                ),
                Ok(result) if result.get("pageCount").is_none() => {
                    // The census needs PDFium; only its absence may skip.
                    let why = result["verification"].as_str().unwrap_or_default();
                    assert!(
                        crate::document_extract::pdfium_unavailable(why),
                        "{policy:?} kept a print it never checked: {result}"
                    );
                    eprintln!("Skipping real blank-page check without PDFium: {why}");
                    return;
                }
                Ok(result) => panic!("{policy:?} kept a blank page: {result}"),
            }
            assert!(!output.exists(), "{policy:?}");
        }
    }
}

/// Real-file end-to-end driver for HTML export, moved here from the GlassPDF
/// core's `write::e2e` when the core left this crate: it drives GlassWork's
/// Chromium authoring, which the core never names. Opt in:
///
/// ```text
/// GLASSWORK_E2E_HTML=page.html GLASSWORK_E2E_OUT=<dir> cargo test --lib e2e_html -- --ignored --nocapture
/// ```
#[cfg(test)]
mod e2e {
    use std::path::PathBuf;

    #[test]
    #[ignore = "needs the pinned Chromium; writes into GLASSWORK_E2E_OUT"]
    fn e2e_html_lookalike_renders_for_inspection() {
        let out_dir = std::env::var("GLASSWORK_E2E_OUT")
            .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
        let output = PathBuf::from(&out_dir).join("e2e-html.pdf");
        let html = std::env::var("GLASSWORK_E2E_HTML")
            .map(|p| std::fs::read_to_string(p).unwrap())
            .unwrap_or_else(|_| "<p>set GLASSWORK_E2E_HTML</p>".to_string());
        let result = super::create_pdf_from_html(&output, &html).unwrap();
        eprintln!("{result:#}");
        let png = crate::glass_pdf::render_page(&output.to_string_lossy(), 1, 1300).unwrap();
        let png_path = PathBuf::from(&out_dir).join("e2e-html.png");
        std::fs::write(&png_path, png).unwrap();
        eprintln!("wrote {}", png_path.display());
    }
}
