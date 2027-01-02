use super::evidence::EvidenceRecord;
use super::path_util::resolve_path;
use super::types::{ToolCategory, ToolManifestEntry};
use crate::security::sandbox::{FileOperation, FileSandbox};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::Arc;

pub use super::shell_tools::{
    classify_shell_command, run_shell_command, shell_command_requires_trust, ShellTool,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolResourceIntent {
    None,
    ConnectorWrite,
    ShellCommand(String),
    /// The source a `python` call runs; the gate judges its text as the
    /// shell's command text is judged.
    PythonScript(String),
    Spreadsheet {
        target: Option<String>,
        model_backed: bool,
    },
    RemoveGroundedSource {
        source_id: Option<String>,
    },
}

/// One filesystem path a tool invocation will touch, as the tool's own
/// argument parser understands it. `path` is the RAW caller-supplied
/// string; the sandbox resolves it, because resolution is policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPathIntent {
    pub path: String,
    pub operation: FileOperation,
}

// Serializable so a recorded run's typed permission contract can be
// replayed exactly (agent/transcript.rs). The gate decides from this value,
// so a replay that reconstructed it by guessing would be testing the guess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolIntent {
    pub category: ToolCategory,
    pub resource: ToolResourceIntent,
    /// Every path this invocation will touch. The gate checks exactly this
    /// list against the sandbox.
    ///
    /// A tool that declares nothing gets NO file access, which is the point:
    /// the gate used to hold its own table keyed by tool name, with a
    /// catch-all arm, so a tool missing from that table silently received
    /// unrestricted filesystem reach. Declaring paths here puts the
    /// knowledge in the one place that already owns the argument shape.
    pub paths: Vec<ToolPathIntent>,
}

impl ToolIntent {
    pub fn new(category: ToolCategory) -> Self {
        Self {
            category,
            resource: ToolResourceIntent::None,
            paths: Vec::new(),
        }
    }

    pub fn with_resource(mut self, resource: ToolResourceIntent) -> Self {
        self.resource = resource;
        self
    }

    /// Declare one path this invocation touches.
    pub fn touching(mut self, path: impl Into<String>, operation: FileOperation) -> Self {
        let path = path.into();
        if !path.trim().is_empty() {
            self.paths.push(ToolPathIntent { path, operation });
        }
        self
    }

    /// Declare the path at `input[key]`, as [`path_argument`] reads it.
    pub fn touching_arg(
        self,
        input: &serde_json::Value,
        key: &str,
        operation: FileOperation,
    ) -> Self {
        match path_argument(input, key) {
            Some(path) => self.touching(path, operation),
            None => self,
        }
    }

    /// Declare a path read from the first present key among `keys`.
    pub fn touching_any(
        self,
        input: &serde_json::Value,
        keys: &[&str],
        operation: FileOperation,
    ) -> Self {
        match keys.iter().find_map(|key| path_argument(input, key)) {
            Some(path) => self.touching(path, operation),
            None => self,
        }
    }

    /// Declare every path in the string array at `input[key]`.
    pub fn touching_array(
        mut self,
        input: &serde_json::Value,
        key: &str,
        operation: FileOperation,
    ) -> Self {
        if let Some(entries) = input.get(key).and_then(|value| value.as_array()) {
            for entry in entries {
                if let Some(path) = entry.as_str() {
                    self = self.touching(path.trim(), operation);
                }
            }
        }
        self
    }
}

/// The path a tool call names at `input[key]`: trimmed, and `None` when it
/// is missing or blank. A tool declares this value to the gate and opens this
/// value, so both read one path.
pub(crate) fn path_argument<'a>(input: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|path| !path.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolEffect {
    ArtifactTextChecks {
        path: std::path::PathBuf,
        checks: Vec<(String, bool)>,
    },
    ArtifactOutputsSelected {
        paths: Vec<std::path::PathBuf>,
    },
    TaskChecklistUpdated {
        items: Vec<crate::storage::agent_todos::TodoItem>,
    },
    GroundedSourceQueued {
        job_id: String,
    },
    SpreadsheetOpened {
        resource_id: String,
        source_path: Option<String>,
    },
    SpreadsheetEdited {
        resource_id: String,
    },
    SpreadsheetExported {
        resource_id: String,
        path: String,
    },
    /// A verification whose required checks passed, naming the saved file
    /// it checked — never a render output derived from it.
    ArtifactVerified {
        path: std::path::PathBuf,
    },
}

#[derive(Debug, Clone, Default)]
pub struct ToolOutcome {
    pub evidence: Vec<EvidenceRecord>,
    pub effects: Vec<ToolEffect>,
    pub activity: serde_json::Value,
}

impl ToolOutcome {
    /// Retain acknowledged side effects without earning evidence or a passed
    /// verification from a failed overall call.
    pub fn after_failure(effects: Vec<ToolEffect>) -> Self {
        Self {
            effects: effects
                .into_iter()
                .filter(|effect| !matches!(effect, ToolEffect::ArtifactVerified { .. }))
                .collect(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ToolValidationContract {
    pub kind: &'static str,
    pub markers: &'static [&'static str],
    pub recovery_hint: &'static str,
    pub preserve_original: bool,
}

impl ToolValidationContract {
    pub fn detects(self, result_payload: &str) -> bool {
        self.markers
            .iter()
            .any(|marker| result_payload.contains(marker))
    }
}

/// For processes that may have performed work before reporting failure.
pub(super) const PROCESS_FAILURE_RECOVERY: &str =
    "Execution may have changed files or external state; failure does not roll back effects. Inspect the output and affected state before retrying. Fix the reported cause and retry only unfinished work; do not blindly rerun a mutating command.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub success: bool,
    pub output: Option<String>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<crate::llm::ImageContent>>,
    /// Auxiliary provider work, separate from the primary model/context usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_usage: Option<Box<crate::agent::service_usage::ServiceUsage>>,
    /// Trusted execution receipt, never parsed from model/tool output text.
    /// Optional for old cassettes; absent means compare returned evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<super::run_control::ToolProgress>,
    /// A successful search that matched nothing. Its output says what was and
    /// was not searched, which is guidance for the agent, never evidence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub found_nothing: bool,
}

impl ToolResult {
    pub fn ok(value: impl Serialize) -> Self {
        let output = match serde_json::to_value(value) {
            Ok(serde_json::Value::String(text)) => text,
            Ok(value) => match serde_json::to_string_pretty(&value) {
                Ok(output) => output,
                Err(error) => {
                    return Self::error(format!("Could not serialize tool result: {error}"))
                }
            },
            Err(error) => return Self::error(format!("Could not serialize tool result: {error}")),
        };

        Self {
            success: true,
            output: Some(output),
            error: None,
            images: None,
            service_usage: None,
            progress: None,
            found_nothing: false,
        }
    }

    /// Errors should name the invalid field or cause, the known/unknown effects,
    /// and a valid recovery or stop condition. Preserve domain diagnostics; do
    /// not suggest retrying a mutation unless its effects have been checked.
    pub fn error(error: impl Into<String>) -> Self {
        Self {
            success: false,
            output: None,
            error: Some(error.into()),
            images: None,
            service_usage: None,
            progress: None,
            found_nothing: false,
        }
    }

    /// Mark actual content change using the tool's existing before/after
    /// bytes. Idempotent writes remain evidence even when execution succeeds.
    pub(crate) fn with_content_change(mut self, before: &[u8], after: &[u8]) -> Self {
        self.progress = Some(if self.success && before != after {
            super::run_control::ToolProgress::Changed
        } else {
            super::run_control::ToolProgress::Evidence
        });
        self
    }

    pub fn with_service_usage(
        mut self,
        usage: Option<crate::agent::service_usage::ServiceUsage>,
    ) -> Self {
        self.service_usage = usage.map(Box::new);
        self
    }

    pub fn with_images(mut self, images: Option<Vec<crate::llm::ImageContent>>) -> Self {
        self.images = images;
        self
    }

    pub fn with_output(mut self, output: impl Into<String>) -> Self {
        self.output = Some(output.into());
        self
    }
}

/// Cap for image bytes attached to a tool result, so one large image cannot
/// blow up the model context.
pub(crate) const IMAGE_ATTACHMENT_CAP_BYTES: u64 = 5 * 1024 * 1024;

/// Cap for UTF-8 text a single file_read returns. The history projection
/// bounds what the model sees regardless; this bounds what the process
/// holds and what the UI event carries.
pub(crate) const TEXT_READ_CAP_BYTES: usize = super::text_read::READ_TEXT_CAP_BYTES;

/// Media type for image extensions tool results can attach.
pub(crate) fn image_media_type(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImagePixelDimensions {
    pub width_px: u32,
    pub height_px: u32,
}

pub(crate) struct ReadImageContent {
    pub image: crate::llm::ImageContent,
    pub byte_size: u64,
    pub dimensions: Option<ImagePixelDimensions>,
}

impl ReadImageContent {
    pub fn dimensions_note(&self) -> &'static str {
        if self.dimensions.is_some() {
            "Encoded pixel dimensions; EXIF orientation is not applied. These are not display units or DPI."
        } else {
            "Pixel dimensions unavailable; only readable PNG/JPEG headers are inspected."
        }
    }
}

/// Inspect encoded PNG/JPEG geometry without decoding the pixel raster.
/// Other attachment formats and unreadable headers remain dimensionless.
fn image_pixel_dimensions(bytes: &[u8], media_type: &str) -> Option<ImagePixelDimensions> {
    let format = match media_type {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        _ => return None,
    };
    let (width_px, height_px) = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()?;
    (width_px > 0 && height_px > 0).then_some(ImagePixelDimensions {
        width_px,
        height_px,
    })
}

/// Read bounded image bytes once, preserving the attachment and exposing
/// header dimensions when available. A growing file cannot evade the cap.
pub(crate) fn read_image_content(
    path: &Path,
    media_type: &str,
    cap_bytes: u64,
) -> Result<ReadImageContent, String> {
    let file = std::fs::File::open(path).map_err(|error| {
        format!(
            "Could not read image '{}': {}",
            path.display(),
            crate::utils::describe_read_error(&error)
        )
    })?;
    let size = file
        .metadata()
        .map_err(|error| format!("Could not stat image '{}': {error}", path.display()))?
        .len();
    if size > cap_bytes {
        return Err(format!(
            "Image '{}' is {size} bytes, above the {cap_bytes}-byte cap for attaching images",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(cap_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read image '{}': {error}", path.display()))?;
    let byte_size = bytes.len() as u64;
    if byte_size > cap_bytes {
        return Err(format!(
            "Image '{}' exceeded the {cap_bytes}-byte cap while reading (at least {byte_size} bytes)",
            path.display()
        ));
    }
    Ok(ReadImageContent {
        dimensions: image_pixel_dimensions(&bytes, media_type),
        image: crate::llm::ImageContent {
            media_type: media_type.to_string(),
            data: STANDARD.encode(&bytes),
        },
        byte_size,
    })
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> serde_json::Value;
    /// Static execution capability used to decide Plan eligibility. A tool
    /// that runs arbitrary code must declare Write even when individual
    /// commands can be assessed as Read. Invocation intent may narrow normal
    /// approval requirements, but cannot grant a writer access to Plan.
    fn category(&self) -> ToolCategory;

    /// Static ability to run caller-supplied code, independent of a particular
    /// invocation's heuristic Read/Write intent. Raw execution tools must
    /// declare this; trust or an edited intent cannot erase the capability.
    fn executes_arbitrary_code(&self) -> bool {
        false
    }

    fn side_effects(&self) -> &str;

    /// Progress semantics for this invocation. A genuine polling tool must
    /// declare Waiting only from a verified pending producer/result, not an
    /// arbitrary model label. Completed, missing or stale jobs are evidence.
    fn progress_semantics(
        &self,
        input: &serde_json::Value,
        _result: &ToolResult,
    ) -> super::run_control::ToolProgress {
        let _ = input;
        // Permission risk says what may happen, not what actually changed.
        // Only native tool-owned receipts can override evidence comparison.
        _result
            .progress
            .unwrap_or(super::run_control::ToolProgress::Evidence)
    }

    /// Return the invocation shape safe to persist in Glass Box events and
    /// diagnostics. Execution and approval still receive the original input.
    /// Tools carrying secret-bearing locators should redact only those fields.
    fn input_for_record(&self, input: &serde_json::Value) -> serde_json::Value {
        input.clone()
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult;

    /// Reject malformed invocation shapes before permission evaluation. This
    /// must be side-effect free and share the tool's execution contract; it
    /// must never infer consent or widen the invocation's resource scope.
    fn validate_input(&self, _input: &serde_json::Value) -> Result<(), String> {
        Ok(())
    }

    /// Describe the security-relevant meaning of one invocation. The gate
    /// consumes this typed contract instead of reverse-engineering private
    /// argument shapes from tool names.
    fn intent(&self, _input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(self.category())
    }

    /// Convert a successful tool result into immutable, citeable evidence.
    /// Most tools are operational and return none. Read tools opt in without
    /// teaching the agent loop their private output schemas.
    fn evidence_from_result(
        &self,
        _input: &serde_json::Value,
        _result: &ToolResult,
    ) -> Vec<EvidenceRecord> {
        Vec::new()
    }

    /// Interpret a successful result once, close to the tool that owns its
    /// schema. The loop applies typed effects and forwards the presentation
    /// summary without matching tool names or parsing provider-specific JSON.
    fn outcome(&self, input: &serde_json::Value, result: &ToolResult) -> ToolOutcome {
        ToolOutcome {
            evidence: self.evidence_from_result(input, result),
            ..ToolOutcome::default()
        }
    }

    /// Side effects that committed before this tool returned a failure.
    /// Default empty: failed calls earn no evidence or verification. A tool
    /// with a non-atomic workflow must explicitly report retained mutations.
    fn effects_after_failure(
        &self,
        _input: &serde_json::Value,
        _result: &ToolResult,
    ) -> Vec<ToolEffect> {
        Vec::new()
    }

    /// Optional malformed-call circuit-breaker contract. A tool names its
    /// own stable error markers and recovery example; the loop only counts
    /// repeated validation failures.
    fn validation_contract(&self) -> Option<ToolValidationContract> {
        None
    }

    /// Whether this tool records the run's final deliverable selection. The
    /// loop asks for a selection only when the run carries such a tool; it
    /// never matches tool names.
    fn selects_run_outputs(&self) -> bool {
        false
    }

    fn manifest_entry(&self) -> ToolManifestEntry {
        ToolManifestEntry {
            name: self.name().to_string(),
            category: self.category(),
            description: self.description().to_string(),
            side_effects: self.side_effects().to_string(),
            parameters_schema: self.parameters_schema(),
        }
    }
}

// File Read Tool
pub struct FileReadTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
}

impl FileReadTool {
    /// The enforcement handle for this tool's working directory.
    fn sandboxed_fs(&self) -> crate::security::sandbox::SandboxedFs {
        crate::security::sandbox::SandboxedFs::new(self.sandbox.clone(), self.default_cwd.clone())
    }

    pub fn new(sandbox: Arc<Mutex<FileSandbox>>) -> Self {
        Self {
            sandbox,
            default_cwd: None,
        }
    }

    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd: cwd,
        }
    }
}

#[async_trait]
impl Tool for FileReadTool {
    fn name(&self) -> &str {
        "file_read"
    }

    fn description(&self) -> &str {
        "Read UTF-8 text and raster images only. Use document_read for PDF, DOCX, XLSX, and PPTX."
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Read).touching_arg(input, "path", FileOperation::Read)
    }

    fn side_effects(&self) -> &str {
        "None. Read-only access to file contents."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to UTF-8 text or a PNG/JPG/GIF/WEBP/BMP image. Use document_read for PDF, DOCX, XLSX, and PPTX."
                },
                "focus": {
                    "type": "string",
                    "description": "Optional question or topic used to select the most relevant citeable passage"
                },
                "startLine": { "type": "integer", "minimum": 1 },
                "endLine": { "type": "integer", "minimum": 1 }
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let raw_path = match path_argument(&input, "path") {
            Some(p) => p,
            None => return ToolResult::error("Missing 'path' parameter"),
        };

        let fs = self.sandboxed_fs();
        let resolved = match fs.authorize(raw_path, FileOperation::Read) {
            Ok(path) => path,
            Err(error) => return ToolResult::error(error),
        };

        if let Some(media_type) = image_media_type(&resolved) {
            return match read_image_content(&resolved, media_type, IMAGE_ATTACHMENT_CAP_BYTES) {
                Ok(attachment) => {
                    let dimensions = attachment.dimensions.map_or_else(
                        || "widthPx: unknown, heightPx: unknown".to_string(),
                        |dimensions| {
                            format!(
                                "widthPx: {}, heightPx: {}",
                                dimensions.width_px, dimensions.height_px
                            )
                        },
                    );
                    ToolResult::ok(format!(
                        "Image file {} ({media_type}, {} KB) attached — inspect it directly. \
                         {dimensions}. {}",
                        resolved.display(),
                        attachment.byte_size.div_ceil(1024),
                        attachment.dimensions_note(),
                    ))
                    .with_images(Some(vec![attachment.image]))
                }
                Err(error) => ToolResult::error(error),
            };
        }

        match super::text_read::LineRange::parse(input.get("startLine"), input.get("endLine")) {
            Ok(Some(range)) => {
                return match range.read(&resolved).await {
                    Ok(content) => ToolResult::ok(content),
                    Err(error) => ToolResult::error(error),
                }
            }
            Err(error) => return ToolResult::error(error),
            Ok(None) => {}
        }
        match super::text_read::read_text_prefix(&resolved, TEXT_READ_CAP_BYTES).await {
            Ok((content, total)) if total > content.len() as u64 => {
                let omitted = total - content.len() as u64;
                ToolResult::ok(format!(
                    "{content}\n[file_read truncated: {omitted} of {total} bytes omitted — \
                     read a narrower slice with inspect startLine/endLine or \
                     search the file instead]"
                ))
            }
            Ok((content, _)) => ToolResult::ok(content),
            Err(e) => {
                let hint = if e.kind() == std::io::ErrorKind::InvalidData {
                    " (file_read supports UTF-8 text and raster images only; use document_read for PDF, DOCX, XLSX, and PPTX)"
                } else {
                    ""
                };
                ToolResult::error(format!("{}{hint}", read_failure_message(&resolved, &e)))
            }
        }
    }

    fn evidence_from_result(
        &self,
        input: &serde_json::Value,
        result: &ToolResult,
    ) -> Vec<EvidenceRecord> {
        if result.images.is_some() {
            return Vec::new();
        }
        let Some(text) = result.output.as_deref() else {
            return Vec::new();
        };
        let Some(raw_path) = path_argument(input, "path") else {
            return Vec::new();
        };
        let path = resolve_path(raw_path, self.default_cwd.as_deref());
        let location = path.to_string_lossy().to_string();
        let title = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(&location)
            .to_string();
        EvidenceRecord::captured(
            "file",
            title,
            location.clone(),
            text,
            input.get("focus").and_then(serde_json::Value::as_str),
            serde_json::json!({ "path": location }),
        )
        .into_iter()
        .collect()
    }
}

/// Where a write kept the file it replaced, appended to its result.
fn previous_version_note(written: &crate::security::sandbox::WrittenFile) -> String {
    written.backup.as_ref().map_or_else(String::new, |backup| {
        format!("\nThe previous version was kept at {}", backup.display())
    })
}

// File Write Tool
pub struct FileWriteTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
}

impl FileWriteTool {
    /// The enforcement handle for this tool's working directory.
    fn sandboxed_fs(&self) -> crate::security::sandbox::SandboxedFs {
        crate::security::sandbox::SandboxedFs::new(self.sandbox.clone(), self.default_cwd.clone())
    }

    pub fn new(sandbox: Arc<Mutex<FileSandbox>>) -> Self {
        Self {
            sandbox,
            default_cwd: None,
        }
    }

    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd: cwd,
        }
    }
}

#[async_trait]
impl Tool for FileWriteTool {
    fn name(&self) -> &str {
        "file_write"
    }

    fn description(&self) -> &str {
        "Write content to a file"
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Write).touching_arg(input, "path", FileOperation::Write)
    }

    fn side_effects(&self) -> &str {
        "Creates or overwrites a file on disk. Parent directories are created if missing."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "The path to write to"
                },
                "content": {
                    "type": "string",
                    "description": "The content to write"
                }
            },
            "required": ["path", "content"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let raw_path = match path_argument(&input, "path") {
            Some(p) => p,
            None => return ToolResult::error("Missing 'path' parameter"),
        };

        let content = match input.get("content").and_then(|v| v.as_str()) {
            Some(c) => c,
            None => return ToolResult::error("Missing 'content' parameter"),
        };

        match self
            .sandboxed_fs()
            .write(raw_path, content.as_bytes(), None)
        {
            Ok(written) => ToolResult::ok(format!(
                "Successfully wrote to {}{}",
                written.path.display(),
                previous_version_note(&written)
            )),
            Err(error) => ToolResult::error(error),
        }
    }
}

// Grep Tool
pub struct GrepTool {
    default_cwd: Option<String>,
    /// The enforcement handle. Search reads file CONTENTS, so it needs the
    /// same policy `inspect` applies, not merely a declared intent.
    fs: crate::security::sandbox::SandboxedFs,
    /// Whether the profile's `inspect` opens documents, so a skip summary
    /// can send the agent there.
    documents_via_inspect: bool,
    run_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl GrepTool {
    pub fn new() -> Self {
        Self {
            default_cwd: None,
            fs: crate::security::sandbox::SandboxedFs::unrestricted(),
            documents_via_inspect: true,
            run_stop: None,
        }
    }

    pub fn with_sandbox(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            default_cwd: cwd.clone(),
            fs: crate::security::sandbox::SandboxedFs::new(sandbox, cwd),
            documents_via_inspect: true,
            run_stop: None,
        }
    }

    pub fn documents_via_inspect(mut self, opens_documents: bool) -> Self {
        self.documents_via_inspect = opens_documents;
        self
    }

    pub fn stopped_by(mut self, run_stop: Option<Arc<std::sync::atomic::AtomicBool>>) -> Self {
        self.run_stop = run_stop;
        self
    }
}

impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search file contents in a directory using a pattern"
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Read).touching_arg(input, "path", FileOperation::List)
    }

    fn side_effects(&self) -> &str {
        "None. Read-only search across file contents."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "The search pattern (regex supported)"
                },
                "path": {
                    "type": "string",
                    "description": "Directory or file to search in"
                },
                "include": {
                    "type": "string",
                    "description": "File glob pattern to include (e.g. '*.rs')"
                }
            },
            "required": ["pattern", "path"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let pattern = match input.get("pattern").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return ToolResult::error("Missing 'pattern' parameter"),
        };

        let raw_path = match path_argument(&input, "path") {
            Some(p) => p,
            None => return ToolResult::error("Missing 'path' parameter"),
        };

        let resolved = self.fs.resolve(raw_path);
        let pattern = pattern.to_string();
        let include = input
            .get("include")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let fs = self.fs.clone();
        let run_stop = self.run_stop.clone();
        let search_stop = run_stop.clone();
        let search = tokio::task::spawn_blocking(move || {
            super::file_search::search(
                &fs,
                &resolved,
                &pattern,
                include.as_deref(),
                search_stop.as_ref(),
            )
        });
        // The thread sees Stop at its next file, page or sheet; the run does
        // not wait for it.
        match until_stopped(run_stop.as_deref(), search).await {
            None => ToolResult::error(super::file_search::STOPPED),
            Some(Ok(Ok(report))) => {
                let mut result = ToolResult::ok(report.render(self.documents_via_inspect));
                result.found_nothing = !report.has_matches();
                result
            }
            Some(Ok(Err(error))) => ToolResult::error(error),
            Some(Err(error)) => ToolResult::error(format!("File search failed: {error}")),
        }
    }

    fn evidence_from_result(
        &self,
        input: &serde_json::Value,
        result: &ToolResult,
    ) -> Vec<EvidenceRecord> {
        let Some(output) = result
            .output
            .as_deref()
            .filter(|value| !result.found_nothing && !value.trim().is_empty())
        else {
            return Vec::new();
        };
        let pattern = input
            .get("pattern")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("search");
        let path = path_argument(input, "path").unwrap_or(".");
        let resolved = resolve_path(path, self.default_cwd.as_deref());
        EvidenceRecord::captured(
            "search",
            format!("Search results for {pattern}"),
            format!(
                "search://{}?q={}",
                resolved.display(),
                super::evidence::stable_digest(pattern)
            ),
            output,
            Some(pattern),
            serde_json::json!({ "path": resolved, "pattern": pattern }),
        )
        .into_iter()
        .collect()
    }
}

// List Directory Tool
pub struct ListDirectoryTool {
    default_cwd: Option<String>,
}

impl ListDirectoryTool {
    pub fn new() -> Self {
        Self { default_cwd: None }
    }

    pub fn with_cwd(cwd: Option<String>) -> Self {
        Self { default_cwd: cwd }
    }
}

impl Default for ListDirectoryTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for ListDirectoryTool {
    fn name(&self) -> &str {
        "list_directory"
    }

    fn description(&self) -> &str {
        "List the contents of a directory with file sizes and types"
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Read).touching_arg(input, "path", FileOperation::List)
    }

    fn side_effects(&self) -> &str {
        "None. Read-only directory listing."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "The directory path to list"
                }
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let raw_path = match path_argument(&input, "path") {
            Some(p) => p,
            None => return ToolResult::error("Missing 'path' parameter"),
        };

        let resolved = resolve_path(raw_path, self.default_cwd.as_deref());

        match tokio::fs::read_dir(&resolved).await {
            Ok(mut entries) => {
                let mut lines = Vec::new();
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let metadata = entry.metadata().await;
                    let (size, kind) = match metadata {
                        Ok(m) => {
                            let kind = if m.is_dir() { "dir" } else { "file" };
                            (m.len(), kind)
                        }
                        Err(_) => (0, "unknown"),
                    };
                    lines.push(format!("{:<8} {:>10}  {}", kind, size, name));
                }
                lines.sort();
                ToolResult::ok(lines.join("\n"))
            }
            Err(e) => ToolResult::error(format!(
                "Failed to list directory {}: {}",
                resolved.display(),
                crate::utils::describe_read_error(&e)
            )),
        }
    }
}

// Web Research Tool (search + fetch + compact extraction)
const WEB_RESEARCH_PAGE_TIMEOUT_SECS: u64 = 8;

/// Runs `future` until it finishes or the run's Stop flag is set, checking
/// the flag every 250 ms. A stopped run drops the pending work.
async fn until_stopped<T>(
    stop: Option<&std::sync::atomic::AtomicBool>,
    future: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::pin!(future);
    loop {
        if stop.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return None;
        }
        let tick = std::time::Duration::from_millis(250);
        if let Ok(result) = tokio::time::timeout(tick, future.as_mut()).await {
            return Some(result);
        }
    }
}

pub struct WebResearchTool {
    web_access: Arc<super::web_access::WebAccess>,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl WebResearchTool {
    pub fn new() -> Self {
        Self::with_web_access(Arc::new(super::web_access::WebAccess::unrestricted()))
    }

    pub fn with_web_access(web_access: Arc<super::web_access::WebAccess>) -> Self {
        Self {
            web_access,
            cancel: None,
        }
    }

    pub fn stopped_by(mut self, run_stop: Option<Arc<std::sync::atomic::AtomicBool>>) -> Self {
        self.cancel = run_stop;
        self
    }
}

impl Default for WebResearchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for WebResearchTool {
    fn name(&self) -> &str {
        "web_research"
    }

    fn description(&self) -> &str {
        "Research a web query, fetch the top result pages, and return compact cited excerpts."
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Sends the query to a web search service and read-only GET requests to permitted result URLs."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The research query"
                },
                "count": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 10,
                    "description": "Maximum number of search results to inspect. Defaults to 5."
                },
                "fetchCount": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 5,
                    "description": "Maximum number of result pages to fetch. Defaults to 3."
                },
                "freshness": {
                    "type": "string",
                    "description": "Optional freshness hint such as day, week, month, or year."
                },
                "trustedOnly": {
                    "type": "boolean",
                    "description": "Restrict results to trusted domains. Defaults to the user's Trusted Sources setting."
                },
                "trustedDomains": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional per-request trusted domains."
                },
                "documentation": super::web_access::DocumentationRequest::schema()
            },
            "required": ["query"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let documentation = match super::web_access::DocumentationRequest::from_input(&input) {
            Ok(request) => request,
            Err(error) => return ToolResult::error(error),
        };
        let web_access = match documentation
            .as_ref()
            .map(|request| self.web_access.for_documentation(request))
            .transpose()
        {
            Ok(Some(access)) => Arc::new(access),
            Ok(None) => self.web_access.clone(),
            Err(error) => return ToolResult::error(error),
        };
        let mut request = match crate::agent::web_research::WebResearchRequest::from_tool_input(
            input.clone(),
            false,
        ) {
            Ok(request) => request,
            Err(error) => {
                return ToolResult::error(error.user_message());
            }
        };
        if let Some(documentation) = &documentation {
            request.query = documentation.query(&request.query);
        }
        let fetch_count = input
            .get("fetchCount")
            .or_else(|| input.get("fetch_count"))
            .or_else(|| input.get("pages"))
            .and_then(|value| value.as_u64())
            .unwrap_or(3)
            .clamp(1, 5) as usize;

        // The project's research policy scopes the query sent to the
        // search service; the returned URLs are filtered again below.
        let mut scoped = request.clone();
        if let Err(error) = web_access.apply_research_policy(&mut scoped) {
            return ToolResult::error(error);
        }
        let search = match crate::agent::web_research::search(scoped).await {
            Ok(search) => search,
            Err(error) => return ToolResult::error(error.user_message()),
        };
        let mut results = search.results;
        results.retain(|result| web_access.result_allowed(&result.url));
        if results.is_empty() {
            let detail = if search.warnings.is_empty() {
                String::new()
            } else {
                format!(" {}", search.warnings.join("; "))
            };
            return ToolResult::error(format!(
                "No web search results were available within the active web access policy.{detail}"
            ));
        }

        let client = match web_access.http_client() {
            Ok(client) => client,
            Err(error) => return ToolResult::error(error),
        };
        let focus = request.query.clone();
        let fetches = results.iter().take(fetch_count).map(|result| {
            let client = client.clone();
            let web_access = web_access.clone();
            let title = result.title.clone();
            let url = result.url.clone();
            let snippet = result.snippet.clone();
            let focus = focus.clone();
            async move {
                if let Err(error) = web_access.ensure_url_allowed(&url, "Web research fetch") {
                    return serde_json::json!({
                        "title": title,
                        "url": url,
                        "snippet": snippet,
                        "fetchStatus": "blocked",
                        "error": error,
                    });
                }
                let response = client
                    .get(&url)
                    .header(
                        reqwest::header::USER_AGENT,
                        "Mozilla/5.0 GlassWork web_research",
                    )
                    .timeout(std::time::Duration::from_secs(
                        WEB_RESEARCH_PAGE_TIMEOUT_SECS,
                    ))
                    .send()
                    .await;
                match response {
                    Ok(resp) => {
                        let status = resp.status();
                        let final_url = resp.url().to_string();
                        if let Err(error) =
                            web_access.ensure_url_allowed(&final_url, "Web research redirect")
                        {
                            return serde_json::json!({
                                "title": title,
                                "url": url,
                                "finalUrl": final_url,
                                "snippet": snippet,
                                "status": status.as_u16(),
                                "fetchStatus": "blocked",
                                "error": error,
                            });
                        }
                        match resp.text().await {
                            Ok(body) if status.is_success() => {
                                let mut output = url_fetch_output(
                                    &url,
                                    &final_url,
                                    status.as_u16(),
                                    &body,
                                    Some(&focus),
                                    None,
                                );
                                if let Some(object) = output.as_object_mut() {
                                    object.insert(
                                        "searchSnippet".to_string(),
                                        serde_json::Value::String(snippet),
                                    );
                                    object.insert(
                                        "fetchStatus".to_string(),
                                        serde_json::Value::String("fetched".to_string()),
                                    );
                                }
                                output
                            }
                            Ok(body) => {
                                let mut output = url_fetch_output(
                                    &url,
                                    &final_url,
                                    status.as_u16(),
                                    &body,
                                    Some(&focus),
                                    None,
                                );
                                if let Some(object) = output.as_object_mut() {
                                    object.insert(
                                        "searchSnippet".to_string(),
                                        serde_json::Value::String(snippet),
                                    );
                                    object.insert(
                                        "error".to_string(),
                                        serde_json::Value::String(format!(
                                            "HTTP {}",
                                            status.as_u16()
                                        )),
                                    );
                                    object.insert(
                                        "fetchStatus".to_string(),
                                        serde_json::Value::String("http_error".to_string()),
                                    );
                                }
                                output
                            }
                            Err(error) => serde_json::json!({
                                "title": title,
                                "url": url,
                                "snippet": snippet,
                                "status": status.as_u16(),
                                "fetchStatus": "failed",
                                "error": format!("Failed to read response body: {error}"),
                            }),
                        }
                    }
                    Err(error) => {
                        if let Some(refusal) =
                            super::web_access::private_address_refusal(&error)
                        {
                            return serde_json::json!({
                                "title": title,
                                "url": url,
                                "snippet": snippet,
                                "fetchStatus": "blocked",
                                "error": format!("Web research fetch blocked: {refusal}"),
                            });
                        }
                        let timed_out = error.is_timeout();
                        serde_json::json!({
                            "title": title,
                            "url": url,
                            "snippet": snippet,
                            "fetchStatus": if timed_out { "timeout" } else { "failed" },
                            "error": if timed_out {
                                format!(
                                    "Page fetch timed out after {WEB_RESEARCH_PAGE_TIMEOUT_SECS} seconds; retained the search snippet."
                                )
                            } else {
                                format!("Request failed: {error}")
                            },
                        })
                    },
                }
            }
        });
        let Some(mut pages) =
            until_stopped(self.cancel.as_deref(), futures::future::join_all(fetches)).await
        else {
            return ToolResult::error("Search page fetching cancelled.");
        };
        if let Some(documentation) = &documentation {
            pages.retain(documentation_page_ready);
            for page in &mut pages {
                // Cite the page actually fetched, not an untrusted cross-domain canonical tag.
                page["canonicalUrl"] = page["url"].clone();
                page["documentation"] = documentation.metadata();
                if let Some(object) = page.as_object_mut() {
                    object.remove("searchSnippet");
                }
            }
            if pages.is_empty() {
                return ToolResult::error("No readable documentation page could be fetched within the requested domains and project policy. Search snippets are not a verified documentation answer; inspect a specific official URL or report the missing evidence.");
            }
        }

        ToolResult::ok(serde_json::json!({
            "query": request.query,
            "provider": request.provider.label(),
            "results": pages,
            "warnings": search.warnings,
        }))
    }

    fn evidence_from_result(
        &self,
        input: &serde_json::Value,
        result: &ToolResult,
    ) -> Vec<EvidenceRecord> {
        let Some(root) = tool_result_json(result) else {
            return Vec::new();
        };
        let focus = input.get("query").and_then(serde_json::Value::as_str);
        let provider = root
            .get("provider")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("web_research");
        root.get("results")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| evidence_from_web_page(entry, focus, provider))
            .collect()
    }

    fn outcome(&self, input: &serde_json::Value, result: &ToolResult) -> ToolOutcome {
        ToolOutcome {
            evidence: self.evidence_from_result(input, result),
            activity: result
                .output
                .as_deref()
                .map(super::tool_activity::web_research)
                .unwrap_or(serde_json::Value::Null),
            ..ToolOutcome::default()
        }
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing query",
            markers: &[super::web_research::MISSING_QUERY_ERROR],
            recovery_hint: "Call web_research with an object like {\"query\":\"acme corp annual report 2025\",\"count\":5,\"fetchCount\":3}.",
            preserve_original: false,
        })
    }
}

fn strip_html_tags(html: &str) -> String {
    let mut output = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                output.push(' ');
            }
            _ if !in_tag => output.push(ch),
            _ => {}
        }
    }
    crate::document_extract::decode_html_entities(&output)
}

/// A file read failure that names the resolved path. A missing file also
/// says how a relative target resolved, its usual cause: the bare OS error
/// named no path at all.
pub(crate) fn read_failure_message(path: &Path, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!(
            "Failed to read file {}: No such file or directory; relative targets resolve \
             from the working directory.",
            path.display()
        )
    } else {
        format!(
            "Failed to read file {}: {}",
            path.display(),
            crate::utils::describe_read_error(error)
        )
    }
}

/// Why `text_edit` refuses the redaction marker. The host replaces
/// secret-shaped values in what the model is shown with
/// `llm::redact::REDACTED` and keeps no mapping back, so writing the marker
/// would overwrite the real secret. Every refusal that involves the marker
/// carries this text.
pub(super) const REDACTION_MARKER_HINT: &str = "[REDACTED] stands for a secret the host \
     removed from what you were shown; the file on disk still holds the real value. Anchor \
     replace edits on nearby text and leave the secret's line alone, and ask the user to \
     change a secret. A file that already contains the literal text [REDACTED] can be edited \
     with replace, as long as new_text holds no more markers than old_text.";

/// How many redaction markers `text` holds.
pub(super) fn redaction_marker_count(text: &str) -> usize {
    text.matches(crate::llm::redact::REDACTED).count()
}

// File Edit Tool (surgical find-and-replace)
pub struct FileEditTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
}

impl FileEditTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd: cwd,
        }
    }
}

#[async_trait]
impl Tool for FileEditTool {
    fn name(&self) -> &str {
        "file_edit"
    }

    fn description(&self) -> &str {
        "Apply a surgical find-and-replace edit to a file. Finds the exact old_text and replaces \
         it with new_text. Fails if old_text is not found or appears more than once (use \
         replace_all: true to replace all occurrences)."
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Write).touching_arg(input, "path", FileOperation::Write)
    }

    fn side_effects(&self) -> &str {
        "Modifies a file on disk by replacing matched text."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "The file to edit" },
                "old_text": { "type": "string", "description": "Exact text to find in the file" },
                "new_text": { "type": "string", "description": "Replacement text" },
                "replace_all": { "type": "boolean", "description": "Replace all occurrences (default: false)" }
            },
            "required": ["path", "old_text", "new_text"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let Some(raw_path) = path_argument(&input, "path") else {
            return ToolResult::error("Missing 'path' parameter");
        };
        let Some(old_text) = input.get("old_text").and_then(|v| v.as_str()) else {
            return ToolResult::error("Missing 'old_text' parameter");
        };
        let Some(new_text) = input.get("new_text").and_then(|v| v.as_str()) else {
            return ToolResult::error("Missing 'new_text' parameter");
        };
        let replace_all = input
            .get("replace_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // An empty old_text matches at every character boundary, so even
        // replace_all would thread new_text through the whole file.
        if old_text.is_empty() {
            return ToolResult::error("old_text is empty; pass the exact text to replace.");
        }
        if old_text == new_text {
            return ToolResult::error(
                "old_text equals new_text, so the edit would change nothing.",
            );
        }

        // The path is authorized once, and the read and the write
        // (`SandboxedFs::write`, the one write owner) both use the path it
        // authorized.
        let fs = crate::security::sandbox::SandboxedFs::new(
            self.sandbox.clone(),
            self.default_cwd.clone(),
        );
        let resolved = match fs.authorize(raw_path, FileOperation::Write) {
            Ok(path) => path,
            Err(error) => return ToolResult::error(error),
        };
        let content = match tokio::fs::read_to_string(&resolved).await {
            Ok(c) => c,
            Err(e) => return ToolResult::error(read_failure_message(&resolved, &e)),
        };

        let count = content.matches(old_text).count();
        if count == 0 {
            // The likeliest miss: an anchor copied from a scrubbed read. The
            // model sees that text in its copy of the file, so say why it is
            // not on disk before it reaches for a whole-file rewrite.
            let hint = if redaction_marker_count(old_text) > 0 {
                format!(" {REDACTION_MARKER_HINT}")
            } else {
                String::new()
            };
            return ToolResult::error(format!(
                "Could not find old_text in {}; it must match the file exactly, including \
                 whitespace and line endings.{hint}",
                resolved.display()
            ));
        }
        if count > 1 && !replace_all {
            return ToolResult::error(format!(
                "Found {count} occurrences of old_text in {}; add surrounding context to make \
                 it unique, or pass replace_all: true.",
                resolved.display()
            ));
        }

        let new_content = if replace_all {
            content.replace(old_text, new_text)
        } else {
            content.replacen(old_text, new_text, 1)
        };

        match fs.write(
            &resolved.to_string_lossy(),
            new_content.as_bytes(),
            Some(content.as_bytes()),
        ) {
            Ok(written) => ToolResult::ok(format!(
                "Edited {} ({} replacement{}){}",
                written.path.display(),
                count,
                if count > 1 { "s" } else { "" },
                previous_version_note(&written)
            ))
            .with_content_change(content.as_bytes(), new_content.as_bytes()),
            Err(error) => ToolResult::error(error),
        }
    }
}

// URL Fetch Tool
/// Error returned when `url_fetch` is called without a `url`. The agent
/// loop's validation circuit breaker matches this exact text, so producer and
/// consumer share the constant instead of a copied string.
pub const MISSING_URL_ERROR: &str = "Missing 'url' parameter";

pub struct UrlFetchTool {
    web_access: Arc<super::web_access::WebAccess>,
}

impl UrlFetchTool {
    pub fn new() -> Self {
        Self::with_web_access(Arc::new(super::web_access::WebAccess::unrestricted()))
    }

    pub fn with_web_access(web_access: Arc<super::web_access::WebAccess>) -> Self {
        Self { web_access }
    }
}

impl Default for UrlFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for UrlFetchTool {
    fn name(&self) -> &str {
        "url_fetch"
    }

    fn description(&self) -> &str {
        "Fetch one known URL with a read-only GET request. Default: a bounded prose passage and citeable snippets. For financial/source tables, table:{mode:\"list\"} discovers static HTML tables; table:{mode:\"read\",tableIndex:0,rowOffset:0,rowLimit:40} captures cell/header/span structure beyond prose limits. Each call fetches again; pass expectedSourceHash while paging. Returned data can be saved explicitly with text_edit; no files are written by this tool."
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Sends one read-only GET request to a specific URL and extracts readable page text."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "The URL to fetch" },
                "focus": { "type": "string", "description": "Optional question or topic used to select the most relevant citeable passage" },
                "headers": { "type": "object", "description": "Optional request headers as key-value pairs" },
                "documentation": super::web_access::DocumentationRequest::schema(),
                "table": crate::document_extract::html_tables::request_schema()
            },
            "required": ["url"]
        })
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let input = normalize_url_fetch_input(input);
        let table_request = match input
            .get("table")
            .cloned()
            .map(crate::document_extract::html_tables::TableRequest::parse)
            .transpose()
        {
            Ok(request) => request,
            Err(error) => return ToolResult::error(error),
        };
        let documentation = match super::web_access::DocumentationRequest::from_input(&input) {
            Ok(request) => request,
            Err(error) => return ToolResult::error(error),
        };
        let web_access = match documentation
            .as_ref()
            .map(|request| self.web_access.for_documentation(request))
            .transpose()
        {
            Ok(Some(access)) => Arc::new(access),
            Ok(None) => self.web_access.clone(),
            Err(error) => return ToolResult::error(error),
        };
        let focus = input
            .get("focus")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let Some(url) = input.get("url").and_then(|v| v.as_str()) else {
            return ToolResult::error(MISSING_URL_ERROR);
        };

        if let Err(error) = web_access.ensure_url_allowed(url, "URL fetch") {
            return ToolResult::error(error);
        }

        let client = match web_access.http_client() {
            Ok(client) => client,
            Err(error) => return ToolResult::error(error),
        };
        let mut builder = client.get(url).header(
            reqwest::header::USER_AGENT,
            "Mozilla/5.0 GlassWork url_fetch",
        );
        if let Some(headers) = input.get("headers").and_then(|v| v.as_object()) {
            for (key, value) in headers {
                if let Some(val) = value.as_str() {
                    builder = builder.header(key.as_str(), val);
                }
            }
        }

        let fetch_started = std::time::Instant::now();
        match builder.send().await {
            Ok(resp) => {
                let status = resp.status();
                let final_url = resp.url().to_string();
                if let Err(error) = web_access.ensure_url_allowed(&final_url, "URL redirect") {
                    return ToolResult::error(error);
                }
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                match resp.text().await {
                    Ok(body) => {
                        let fetch_ms = fetch_started.elapsed().as_millis();
                        let extraction_started = std::time::Instant::now();
                        // Preserve the actual HTTP failure instead of replacing it with
                        // a misleading "table missing" error from an error page.
                        let mut output = if let Some(request) =
                            table_request.as_ref().filter(|_| status.is_success())
                        {
                            match url_table_output(url, &final_url, status.as_u16(), &body, request)
                            {
                                Ok(output) => output,
                                Err(error) => return ToolResult::error(error),
                            }
                        } else {
                            url_fetch_output(
                                url,
                                &final_url,
                                status.as_u16(),
                                &body,
                                focus.as_deref(),
                                content_type.as_deref(),
                            )
                        };
                        output["timings"] = serde_json::json!({
                            "fetchAndBodyMs": fetch_ms,
                            "extractionMs": extraction_started.elapsed().as_millis(),
                        });
                        if let Some(documentation) = &documentation {
                            if table_request.is_none() && !documentation_page_ready(&output) {
                                return ToolResult::error(documentation_fetch_failure_message(
                                    status.as_u16(),
                                    &output,
                                ));
                            }
                            output["canonicalUrl"] = output["url"].clone();
                            output["documentation"] = documentation.metadata();
                        }
                        let output = if table_request.is_some() && status.is_success() {
                            // Compact cell records keep complete financial statements
                            // below the model-history projection budget when possible.
                            if let Err(error) =
                                crate::document_extract::html_tables::check_output_size(&output)
                            {
                                return ToolResult::error(error);
                            }
                            serde_json::to_string(&output).unwrap_or_default()
                        } else {
                            serde_json::to_string_pretty(&output).unwrap_or_default()
                        };
                        if status.is_success() {
                            ToolResult::ok(output)
                        } else {
                            ToolResult::error(format!("HTTP {}", status.as_u16()))
                                .with_output(output)
                        }
                    }
                    Err(e) => ToolResult::error(format!("Failed to read response body: {e}")),
                }
            }
            Err(e) => ToolResult::error(match super::web_access::private_address_refusal(&e) {
                Some(refusal) => format!("URL fetch blocked: {refusal}"),
                None => format!("Request failed: {e}"),
            }),
        }
    }

    fn evidence_from_result(
        &self,
        input: &serde_json::Value,
        result: &ToolResult,
    ) -> Vec<EvidenceRecord> {
        let Some(page) = tool_result_json(result) else {
            return Vec::new();
        };
        if page.get("table").is_some() {
            return evidence_from_html_table(&page).into_iter().collect();
        }
        let focus = input.get("focus").and_then(serde_json::Value::as_str);
        evidence_from_web_page(&page, focus, "url_fetch")
            .into_iter()
            .collect()
    }

    fn outcome(&self, input: &serde_json::Value, result: &ToolResult) -> ToolOutcome {
        ToolOutcome {
            evidence: self.evidence_from_result(input, result),
            activity: result
                .output
                .as_deref()
                .map(super::tool_activity::url_fetch)
                .unwrap_or(serde_json::Value::Null),
            ..ToolOutcome::default()
        }
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing url",
            markers: &[MISSING_URL_ERROR],
            recovery_hint: "Call url_fetch with an object like {\"url\":\"https://example.com\"}.",
            preserve_original: false,
        })
    }
}

fn normalize_url_fetch_input(input: serde_json::Value) -> serde_json::Value {
    if let Some(url) = input
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return serde_json::json!({ "url": url });
    }
    let Some(mut object) = input.as_object().cloned() else {
        return input;
    };
    if !object.contains_key("url") {
        for key in [
            "uri",
            "href",
            "target",
            "endpoint",
            "sourceUrl",
            "source_url",
            "link",
        ] {
            if let Some(value) = object.get(key).and_then(|value| value.as_str()) {
                if !value.trim().is_empty() {
                    object.insert(
                        "url".to_string(),
                        serde_json::Value::String(value.trim().to_string()),
                    );
                    break;
                }
            }
        }
    }
    serde_json::Value::Object(object)
}

fn url_table_output(
    requested_url: &str,
    final_url: &str,
    status: u16,
    html: &str,
    request: &crate::document_extract::html_tables::TableRequest,
) -> Result<serde_json::Value, String> {
    let mut output = crate::document_extract::html_tables::extract(html, final_url, request)?;
    output["requestedUrl"] = serde_json::json!(requested_url);
    output["url"] = serde_json::json!(final_url);
    output["canonicalUrl"] = serde_json::json!(
        extract_canonical_url(html, final_url).unwrap_or_else(|| final_url.to_string())
    );
    output["status"] = serde_json::json!(status);
    output["title"] =
        serde_json::json!(extract_html_title(html).unwrap_or_else(|| final_url.to_string()));
    output["retrievedAt"] = serde_json::json!(chrono::Utc::now().to_rfc3339());
    output["guidance"] = serde_json::json!("Use tables/list to choose a source table, then page table/read using nextRowOffset/nextColumnOffset and expectedSourceHash. cells keep zero-based source origins and spans; headerCells provide explicit header context. Save useful structured results with text_edit for later work; this fetch writes no files. Missing facts in one window do not mean the source lacks them. No static tables means image/JavaScript sources need another extraction path.");
    crate::document_extract::html_tables::check_output_size(&output)?;
    Ok(output)
}

fn evidence_from_html_table(page: &serde_json::Value) -> Option<EvidenceRecord> {
    if !(200..300).contains(&page.get("status")?.as_u64()?) {
        return None;
    }
    let table = page.get("table")?;
    if table.get("cells")?.as_array()?.is_empty() {
        return None;
    }
    let source_url = page.get("url")?.as_str()?;
    let title = page
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(source_url);
    let raw = serde_json::to_string(&serde_json::json!({
        "cellDefaults":page["cellDefaults"],
        "declaredRowSpanDefault":page["declaredRowSpanDefault"],
        "table":table
    }))
    .ok()?;
    let facts = crate::document_extract::financial_table_facts::evidence_lines(table);
    let fact_text = facts.join("\n");
    let passage = if facts.is_empty()
        || fact_text.chars().count() + raw.chars().count() + 2
            > super::evidence::MAX_CAPTURED_PASSAGE_CHARS
    {
        raw
    } else {
        format!("{fact_text}\n\n{raw}")
    };
    EvidenceRecord::captured(
        "web",
        title,
        source_url,
        passage,
        None,
        serde_json::json!({"provider":"url_fetch","sourceHash":page["sourceHash"],
            "sourceHashScope":page["sourceHashScope"],"rawHtmlHash":page["rawHtmlHash"],
            "tableIndex":table["tableIndex"],"rowOffset":table["rowOffset"],"columnOffset":table["columnOffset"],
            "retrievedAt":page["retrievedAt"],"contentScope":"structured_table_window","truncated":page["truncated"]}),
    )
}

const URL_FETCH_TEXT_LIMIT_CHARS: usize = 8_000;

/// `application/json` or any `+json` type (`application/ld+json`), with
/// parameters such as `charset` ignored.
fn is_json_content_type(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    essence == "application/json" || essence.ends_with("+json")
}

/// `content_type` is the response's Content-Type header, `None` where the
/// caller has none to pass (web search's page reads), which keeps the HTML
/// path. A JSON body skips the HTML extractor, which would collapse it to
/// one block no focus can select inside: it returns its raw head and says
/// so, and what can read further.
fn url_fetch_output(
    requested_url: &str,
    final_url: &str,
    status: u16,
    html: &str,
    focus: Option<&str>,
    content_type: Option<&str>,
) -> serde_json::Value {
    if let Some(content_type) = content_type.filter(|value| is_json_content_type(value)) {
        let total_chars = html.chars().count();
        let head: String = html.chars().take(URL_FETCH_TEXT_LIMIT_CHARS).collect();
        let returned_text_chars = head.chars().count();
        let text = if returned_text_chars < total_chars {
            format!(
                "{head}\n[JSON truncated: the first {returned_text_chars} of {total_chars} \
                 characters]"
            )
        } else {
            head
        };
        return serde_json::json!({
            "requestedUrl": requested_url,
            "url": final_url,
            "canonicalUrl": final_url,
            "status": status,
            "title": final_url,
            "snippets": citeable_snippets(final_url, final_url, &text, focus),
            "text": text,
            "extraction": {
                "strategy": "json_head",
                "contentType": content_type,
                "totalChars": total_chars,
                "returnedTextChars": returned_text_chars,
                "textLimitChars": URL_FETCH_TEXT_LIMIT_CHARS,
                "recoveryHint": format!(
                    "JSON body: this is the first {returned_text_chars} of {total_chars} \
                     characters. focus and table requests do not select inside JSON, and a \
                     refetch returns the same head. Parse it in code (python, or shell piping \
                     the response to a parser) if this run has either; otherwise use a \
                     narrower endpoint or another source."
                ),
                "likelyJavascriptShell": false,
            },
        });
    }
    let extraction =
        crate::document_extract::extract_web_page(html, focus, URL_FETCH_TEXT_LIMIT_CHARS);
    let returned_text_chars = extraction.text.chars().count();
    let title = extract_html_title(html).unwrap_or_else(|| final_url.to_string());
    let canonical_url =
        extract_canonical_url(html, final_url).unwrap_or_else(|| final_url.to_string());
    let snippets = citeable_snippets(&title, final_url, &extraction.text, focus);
    serde_json::json!({
        "requestedUrl": requested_url,
        "url": final_url,
        "canonicalUrl": canonical_url,
        "status": status,
        "title": title,
        "text": extraction.text,
        "snippets": snippets,
        "extraction": {
            "strategy": extraction.strategy,
            "contentScope": "selected_excerpt",
            "textLimitChars": URL_FETCH_TEXT_LIMIT_CHARS,
            "returnedTextChars": returned_text_chars,
            "visibleTextChars": extraction.visible_text_chars,
            "recoveryHint": "For financial or other static HTML table rows, call inspect on this URL with request:{\"type\":\"tables\"}, then request:{\"type\":\"table\",\"tableIndex\":0,\"rowOffset\":0,\"rowLimit\":40} for structured cells, headers and paging. Refetch with focus for omitted prose. This selected excerpt is not the complete source; missing facts here do not prove the source lacks them. Images or JavaScript tables require another supported source or extraction path.",
            "structuredDataItems": extraction.structured_data_items,
            "likelyJavascriptShell": extraction.likely_javascript_shell,
        },
    })
}

fn tool_result_json(result: &ToolResult) -> Option<serde_json::Value> {
    result
        .output
        .as_deref()
        .and_then(|output| serde_json::from_str(output).ok())
}

fn documentation_page_ready(page: &serde_json::Value) -> bool {
    page.get("status")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|status| (200..300).contains(&status))
        && page.get("error").is_none_or(serde_json::Value::is_null)
        && page
            .get("text")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
        && page
            .pointer("/extraction/likelyJavascriptShell")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
}

/// Only known status and fixed extraction reasons leave the rejected-page path.
/// The body, URL and headers must not become error prose or citation evidence.
fn documentation_fetch_failure_message(status: u16, page: &serde_json::Value) -> String {
    let reason = if !(200..300).contains(&status) {
        "the HTTP response was not successful"
    } else if page.get("error").is_some_and(|error| !error.is_null()) {
        "page retrieval reported an error"
    } else if page
        .get("text")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|text| text.trim().is_empty())
    {
        "no readable text was extracted"
    } else if page
        .pointer("/extraction/likelyJavascriptShell")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        "the extracted page was flagged as a possible JavaScript application shell"
    } else {
        "the extracted page did not meet the documentation requirements"
    };
    format!(
        "The documentation URL did not return a readable successful page (HTTP {status}: {reason}). Do not answer from a search snippet or an empty application shell."
    )
}

fn evidence_from_web_page(
    page: &serde_json::Value,
    focus: Option<&str>,
    provider: &str,
) -> Option<EvidenceRecord> {
    let object = page.as_object()?;
    let fetch_failed = object.get("error").is_some_and(|value| !value.is_null());
    let status = object
        .get("status")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(if fetch_failed { 0 } else { 200 });
    if status >= 400 && !has_search_snippet(object) {
        return None;
    }
    let location = ["canonicalUrl", "url", "requestedUrl"]
        .iter()
        .find_map(|key| object.get(*key).and_then(serde_json::Value::as_str))?;
    let title = object
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(location);
    let extracted_passage = object
        .get("text")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            object
                .get("snippets")
                .and_then(serde_json::Value::as_array)
                .map(|snippets| {
                    snippets
                        .iter()
                        .filter_map(|snippet| {
                            snippet.get("excerpt").and_then(serde_json::Value::as_str)
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|value| !value.trim().is_empty())
        });
    let search_passage = ["searchSnippet", "snippet"]
        .iter()
        .find_map(|key| object.get(*key).and_then(serde_json::Value::as_str))
        .filter(|value| !value.trim().is_empty());
    let likely_shell = object
        .get("extraction")
        .and_then(serde_json::Value::as_object)
        .and_then(|metadata| metadata.get("likelyJavascriptShell"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let passage = match (extracted_passage, search_passage) {
        (Some(extracted), Some(snippet))
            if fetch_failed
                || likely_shell
                || focus_relevance(&extracted, focus) < focus_relevance(snippet, focus) =>
        {
            format!("{snippet}\n{extracted}")
        }
        (Some(extracted), _) => extracted,
        (None, Some(snippet)) => snippet.to_string(),
        (None, None) => return None,
    };
    EvidenceRecord::captured(
        "web",
        title,
        location,
        passage,
        focus,
        serde_json::json!({
            "uri": location,
            "url": location,
            "title": title,
            "provider": provider,
            "status": status,
            "fetchFailed": fetch_failed,
            "documentation": object.get("documentation"),
        }),
    )
}

fn has_search_snippet(object: &serde_json::Map<String, serde_json::Value>) -> bool {
    ["searchSnippet", "snippet"].iter().any(|key| {
        object
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    })
}

fn focus_relevance(text: &str, focus: Option<&str>) -> usize {
    let lower = text.to_lowercase();
    focus
        .unwrap_or_default()
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| term.len() >= 3)
        .map(|term| lower.matches(term).count())
        .sum()
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let title_open_end = lower[start..].find('>')? + start + 1;
    let end = lower[title_open_end..].find("</title>")? + title_open_end;
    let title = strip_html_tags(&html[title_open_end..end])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

fn extract_canonical_url(html: &str, base_url: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(offset) = lower[cursor..].find("<link") {
        let start = cursor + offset;
        let end = lower[start..]
            .find('>')
            .map(|value| start + value)
            .unwrap_or(html.len());
        let tag = &html[start..end];
        let tag_lower = tag.to_ascii_lowercase();
        if tag_lower.contains("rel=\"canonical\"") || tag_lower.contains("rel='canonical'") {
            if let Some(href) = html_attr(tag, "href") {
                return url::Url::parse(&href)
                    .or_else(|_| url::Url::parse(base_url).and_then(|base| base.join(&href)))
                    .ok()
                    .map(|url| url.to_string());
            }
        }
        cursor = end.saturating_add(1);
    }
    None
}

fn html_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    for quote in ['"', '\''] {
        let pattern = format!("{attr}={quote}");
        let Some(start) = lower.find(&pattern).map(|value| value + pattern.len()) else {
            continue;
        };
        let Some(end) = tag[start..].find(quote).map(|value| value + start) else {
            continue;
        };
        let value = tag[start..end].trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

fn citeable_snippets(
    title: &str,
    url: &str,
    text: &str,
    focus: Option<&str>,
) -> Vec<serde_json::Value> {
    let mut sentences = text
        .lines()
        .flat_map(|line| line.split(". "))
        .map(str::trim)
        .filter(|sentence| sentence.len() >= 60)
        .enumerate()
        .map(|(index, sentence)| (index, focus_relevance(sentence, focus), sentence))
        .collect::<Vec<_>>();
    if sentences.iter().any(|(_, score, _)| *score > 0) {
        sentences.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    }
    sentences
        .into_iter()
        .take(3)
        .map(|(_, _, excerpt)| {
            let excerpt = excerpt.trim();
            let excerpt = if excerpt.len() > 600 {
                format!("{}...", truncate_chars(excerpt, 600))
            } else {
                excerpt.to_string()
            };
            serde_json::json!({
                "title": title,
                "url": url,
                "excerpt": excerpt,
            })
        })
        .collect()
}

fn truncate_chars(input: &str, max_len: usize) -> String {
    input.chars().take(max_len).collect()
}

#[cfg(test)]
mod tests {
    /// A search that matched nothing says what it skipped; that text is
    /// guidance, never evidence. One that matched is evidence.
    #[tokio::test]
    async fn a_no_match_search_with_skipped_files_creates_no_evidence() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("report.docx"), b"PK\0").unwrap();
        std::fs::write(directory.path().join("memo.txt"), "needle\n").unwrap();
        let tool = GrepTool::new();
        let input =
            |pattern: &str| serde_json::json!({ "pattern": pattern, "path": directory.path() });

        let missed = tool.execute(input("absent")).await;
        assert!(missed.success && missed.found_nothing);
        assert!(missed.output.as_deref().unwrap().contains("1 unreadable"));
        assert!(tool
            .evidence_from_result(&input("absent"), &missed)
            .is_empty());

        let found = tool.execute(input("needle")).await;
        assert!(found.success && !found.found_nothing);
        assert_eq!(tool.evidence_from_result(&input("needle"), &found).len(), 1);
    }

    #[test]
    fn successful_write_permission_alone_is_not_a_change_receipt() {
        struct WriteRisk;
        #[async_trait]
        impl Tool for WriteRisk {
            fn name(&self) -> &str {
                "shell"
            }
            fn description(&self) -> &str {
                "write-risk control"
            }
            fn parameters_schema(&self) -> serde_json::Value {
                serde_json::json!({"type":"object"})
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Write
            }
            fn side_effects(&self) -> &str {
                "may write"
            }
            async fn execute(&self, _: serde_json::Value) -> ToolResult {
                ToolResult::ok("success")
            }
        }
        let input = serde_json::json!({"command":"mkdir -p existing"});
        let result = ToolResult::ok("success");
        assert_eq!(
            WriteRisk.progress_semantics(&input, &result),
            super::super::run_control::ToolProgress::Evidence
        );
    }

    #[test]
    fn progress_receipts_require_actual_changed_content_not_success_or_output_claims() {
        use super::super::run_control::ToolProgress;
        let no_op = ToolResult::ok("saved").with_content_change(b"same", b"same");
        assert_eq!(no_op.progress, Some(ToolProgress::Evidence));
        let changed = ToolResult::ok("saved").with_content_change(b"old", b"new");
        assert_eq!(changed.progress, Some(ToolProgress::Changed));
        let failed = ToolResult::error("failed").with_content_change(b"old", b"new");
        assert_eq!(failed.progress, Some(ToolProgress::Evidence));
        let forged = ToolResult::ok(serde_json::json!({"progress":"changed"}));
        assert!(forged.progress.is_none());
    }

    use super::*;

    #[test]
    fn partial_failure_retains_mutations_but_never_verification() {
        let outcome = ToolOutcome::after_failure(vec![
            ToolEffect::SpreadsheetEdited {
                resource_id: "synthetic".into(),
            },
            ToolEffect::ArtifactVerified {
                path: "unverified.xlsx".into(),
            },
        ]);
        assert_eq!(
            outcome.effects,
            vec![ToolEffect::SpreadsheetEdited {
                resource_id: "synthetic".into()
            }]
        );
        assert!(outcome.evidence.is_empty());
        assert!(outcome.activity.is_null());
    }

    struct Unserializable;

    impl Serialize for Unserializable {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            Err(<S::Error as serde::ser::Error>::custom(
                "serialization failed",
            ))
        }
    }

    /// A valid 1x1 transparent PNG.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn image_read_reports_encoded_png_jpeg_pixels_without_changing_bytes() {
        let dir = tempfile::tempdir().unwrap();
        for (format, extension, media_type) in [
            (image::ImageFormat::Png, "png", "image/png"),
            (image::ImageFormat::Jpeg, "jpg", "image/jpeg"),
        ] {
            let mut encoded = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image::RgbImage::new(23, 11))
                .write_to(&mut encoded, format)
                .unwrap();
            let bytes = encoded.into_inner();
            let path = dir.path().join(format!("fixture.{extension}"));
            std::fs::write(&path, &bytes).unwrap();
            // Exactly-at-cap files still attach; metadata describes those same bytes.
            let attachment = read_image_content(&path, media_type, bytes.len() as u64).unwrap();
            assert_eq!(attachment.byte_size, bytes.len() as u64);
            assert_eq!(attachment.image.data, STANDARD.encode(&bytes));
            assert_eq!(attachment.image.media_type, media_type);
            assert_eq!(
                serde_json::to_value(attachment.dimensions).unwrap(),
                serde_json::json!({"widthPx":23,"heightPx":11})
            );
            assert!(attachment
                .dimensions_note()
                .contains("EXIF orientation is not applied"));
            assert!(attachment
                .dimensions_note()
                .contains("not display units or DPI"));
            assert!(read_image_content(&path, media_type, bytes.len() as u64 - 1).is_err());
        }
    }

    #[test]
    fn image_read_keeps_unsupported_and_unreadable_headers_dimensionless() {
        let dir = tempfile::tempdir().unwrap();
        // A supported attachment format must not be claimed as dimension-inspected.
        let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b";
        for (name, media_type, bytes) in [
            ("fixture.gif", "image/gif", gif.as_slice()),
            ("broken.png", "image/png", b"\x89PNG\r\n\x1a\n".as_slice()),
            ("broken.jpg", "image/jpeg", b"not a jpeg".as_slice()),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let attachment = read_image_content(&path, media_type, bytes.len() as u64).unwrap();
            assert_eq!(attachment.dimensions, None);
            assert_eq!(attachment.image.data, STANDARD.encode(bytes));
            assert!(attachment.dimensions_note().contains("unavailable"));
        }
    }

    #[test]
    fn tool_result_ok_preserves_plain_text() {
        let result = ToolResult::ok("done");

        assert!(result.success);
        assert_eq!(result.output.as_deref(), Some("done"));
        assert!(result.error.is_none());
        assert!(result.images.is_none());
    }

    #[test]
    fn tool_result_ok_serializes_structured_values() {
        let result = ToolResult::ok(serde_json::json!({ "status": "done", "count": 2 }));
        let output: serde_json::Value =
            serde_json::from_str(result.output.as_deref().expect("serialized output")).unwrap();

        assert!(result.success);
        assert_eq!(output, serde_json::json!({ "status": "done", "count": 2 }));
    }

    #[test]
    fn tool_result_ok_converts_serialization_failure_to_error() {
        let result = ToolResult::ok(Unserializable);

        assert!(!result.success);
        assert!(result.output.is_none());
        assert!(result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("serialization failed")));
    }

    #[test]
    fn tool_result_error_has_the_standard_failure_shape() {
        let result = ToolResult::error("failed");

        assert!(!result.success);
        assert!(result.output.is_none());
        assert_eq!(result.error.as_deref(), Some("failed"));
        assert!(result.images.is_none());
    }

    #[test]
    fn tool_result_json_without_images_field_deserializes() {
        let raw = r#"{"success":true,"output":"done","error":null}"#;
        let result: ToolResult = serde_json::from_str(raw).expect("old tool result should parse");
        assert!(result.images.is_none());
    }

    #[tokio::test]
    async fn file_read_attaches_small_images() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("tiny.png");
        std::fs::write(&png, TINY_PNG).unwrap();
        let tool = FileReadTool::new(Arc::new(Mutex::new(FileSandbox::new())));

        let result = tool
            .execute(serde_json::json!({ "path": png.to_string_lossy() }))
            .await;

        assert!(result.success, "error: {:?}", result.error);
        let images = result.images.expect("image should be attached");
        assert_eq!(images[0].media_type, "image/png");
        assert_eq!(images[0].data, STANDARD.encode(TINY_PNG));
        let output = result.output.unwrap();
        assert!(output.contains("attached"));
        assert!(output.contains("widthPx: 1, heightPx: 1"));
        assert!(output.contains("Encoded pixel dimensions"));
        assert!(output.contains("EXIF orientation is not applied"));
    }

    #[tokio::test]
    async fn file_read_caps_giant_text_files_with_an_explicit_notice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("giant.log");
        let content = format!("first line stays\n{}", "x".repeat(TEXT_READ_CAP_BYTES));
        std::fs::write(&path, &content).unwrap();
        let tool = FileReadTool::new(Arc::new(Mutex::new(FileSandbox::new())));

        let result = tool
            .execute(serde_json::json!({ "path": path.to_string_lossy() }))
            .await;

        assert!(result.success, "error: {:?}", result.error);
        let output = result.output.unwrap();
        assert!(output.len() < TEXT_READ_CAP_BYTES + 512);
        assert!(output.starts_with("first line stays"));
        assert!(output.contains("[file_read truncated:"), "notice present");
        // A file under the cap passes byte-identical.
        let small = dir.path().join("small.txt");
        std::fs::write(&small, "tiny").unwrap();
        let small_result = tool
            .execute(serde_json::json!({ "path": small.to_string_lossy() }))
            .await;
        assert_eq!(small_result.output.as_deref(), Some("tiny"));
    }

    /// A missing file names the path the target resolved to, so a model
    /// that guessed the wrong base directory sees where it looked.
    #[tokio::test]
    async fn a_missing_file_names_the_resolved_path() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let read = FileReadTool::with_cwd(sandbox.clone(), Some(cwd.clone()))
            .execute(serde_json::json!({ "path": "src/missing.rs" }))
            .await;
        let edit = FileEditTool::with_cwd(sandbox, Some(cwd))
            .execute(serde_json::json!({
                "path": "src/missing.rs", "old_text": "a", "new_text": "b"
            }))
            .await;
        for result in [read, edit] {
            assert!(!result.success);
            let error = result.error.unwrap_or_default();
            assert!(
                error.contains(&format!(
                    "src{}missing.rs: No such file",
                    std::path::MAIN_SEPARATOR
                )) && error.contains("relative targets resolve from the working directory"),
                "{error}"
            );
            let named = error
                .strip_prefix("Failed to read file ")
                .and_then(|rest| rest.split_once(": No such file"))
                .map(|(path, _)| Path::new(path).is_absolute());
            assert_eq!(named, Some(true), "{error}");
        }
    }

    #[tokio::test]
    async fn file_read_rejects_oversize_images_naming_size_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.png");
        let size = IMAGE_ATTACHMENT_CAP_BYTES + 1;
        std::fs::write(&big, vec![0u8; size as usize]).unwrap();
        let tool = FileReadTool::new(Arc::new(Mutex::new(FileSandbox::new())));

        let result = tool
            .execute(serde_json::json!({ "path": big.to_string_lossy() }))
            .await;

        assert!(!result.success);
        assert!(result.images.is_none());
        let error = result.error.unwrap();
        assert!(error.contains(&size.to_string()), "names the size: {error}");
        assert!(
            error.contains(&IMAGE_ATTACHMENT_CAP_BYTES.to_string()),
            "names the cap: {error}"
        );
    }

    #[test]
    fn url_fetch_normalizes_alternate_url_fields_and_returns_citeable_snippets() {
        let input = normalize_url_fetch_input(serde_json::json!({
            "href": "https://example.com/page"
        }));
        assert_eq!(
            input.get("url").and_then(|value| value.as_str()),
            Some("https://example.com/page")
        );

        let output = url_fetch_output(
            "https://example.com/page",
            "https://example.com/page",
            200,
            "<html><head><title>Example Page</title><link rel=\"canonical\" href=\"/canonical\"></head><body><p>This is a long citeable sentence about the example page that contains enough substance to become a source snippet for the model.</p></body></html>",
            Some("example source snippet"),
            None,
        );

        assert_eq!(output["title"], "Example Page");
        assert_eq!(output["canonicalUrl"], "https://example.com/canonical");
        assert!(output["text"]
            .as_str()
            .unwrap_or_default()
            .contains("long citeable sentence"));
        assert_eq!(output["snippets"][0]["url"], "https://example.com/page");
    }

    #[test]
    fn url_fetch_discloses_excerpt_and_focus_recovers_a_later_table() {
        let filler = (0..160)
            .map(|index| format!("<p>General introduction {index}: products and services have a long operating history and are described in this report.</p>"))
            .collect::<String>();
        let html = format!("<html><head><title>Quarterly results</title></head><body>{filler}<table><tr><th>Operating cash flow</th><th>Quarter ended June 30</th></tr><tr><td>Net cash from operating activities</td><td>31,862 million</td></tr></table></body></html>");
        let unfocused = url_fetch_output(
            "https://example.com/results",
            "https://example.com/results",
            200,
            &html,
            None,
            None,
        );
        assert_eq!(unfocused["extraction"]["contentScope"], "selected_excerpt");
        assert_eq!(
            unfocused["extraction"]["textLimitChars"],
            URL_FETCH_TEXT_LIMIT_CHARS
        );
        assert!(
            unfocused["extraction"]["visibleTextChars"]
                .as_u64()
                .unwrap()
                > URL_FETCH_TEXT_LIMIT_CHARS as u64
        );
        assert!(!unfocused["text"].as_str().unwrap().contains("31,862"));
        assert!(unfocused["extraction"]["recoveryHint"]
            .as_str()
            .unwrap()
            .contains("Refetch"));
        let focused = url_fetch_output(
            "https://example.com/results",
            "https://example.com/results",
            200,
            &html,
            Some("operating cash flow quarter June 30"),
            None,
        );
        assert!(
            focused["text"].as_str().unwrap().contains("31,862"),
            "focused read must recover data beyond initial excerpt: {focused}"
        );
        assert_eq!(focused["extraction"]["contentScope"], "selected_excerpt");
    }

    /// A JSON URL (SEC submissions, companyfacts) went through the HTML
    /// extractor: one block, cut to 8,000 chars, with a hint to refetch with
    /// focus, which cannot select inside it. It now says it is the head of a
    /// JSON body and names what can read further, and compact JSON is never
    /// mistaken for a JavaScript shell.
    #[test]
    fn a_json_url_returns_its_head_and_says_what_reads_further() {
        let records: Vec<String> = (0..2_000)
            .map(|index| format!("{{\"form\":\"10-Q\",\"n\":{index}}}"))
            .collect();
        let body = format!("{{\"filings\":[{}]}}", records.join(","));
        assert!(body.chars().count() > URL_FETCH_TEXT_LIMIT_CHARS);
        for content_type in [
            "application/json",
            "application/vnd.sec+json; charset=utf-8",
        ] {
            let output = url_fetch_output(
                "https://data.example/submissions.json",
                "https://data.example/submissions.json",
                200,
                &body,
                Some("latest 10-Q accession number"),
                Some(content_type),
            );
            let extraction = &output["extraction"];
            assert_eq!(extraction["strategy"], "json_head", "{content_type}");
            assert_eq!(extraction["contentType"], content_type);
            assert_eq!(extraction["totalChars"], body.chars().count());
            assert_eq!(extraction["returnedTextChars"], URL_FETCH_TEXT_LIMIT_CHARS);
            assert_eq!(extraction["likelyJavascriptShell"], false);
            let hint = extraction["recoveryHint"].as_str().unwrap();
            assert!(hint.contains("do not select inside JSON"), "{hint}");
            assert!(!hint.contains("curl -o"), "{hint}");
            let text = output["text"].as_str().unwrap();
            assert!(
                text.starts_with(&body[..URL_FETCH_TEXT_LIMIT_CHARS]),
                "raw head"
            );
            assert!(
                text.contains("[JSON truncated: the first 8000 of"),
                "{text}"
            );
            assert!(documentation_page_ready(&output));
        }
        // Without a Content-Type (web search's page reads) the HTML path runs.
        let untyped = url_fetch_output(
            "https://data.example/submissions.json",
            "https://data.example/submissions.json",
            200,
            &body,
            None,
            None,
        );
        assert_ne!(untyped["extraction"]["strategy"], "json_head");
        assert!(!is_json_content_type("text/html; charset=utf-8"));
        assert!(!is_json_content_type("application/xml"));
    }

    #[test]
    fn registered_financial_table_evidence_requires_one_distinct_scale_in_caption() {
        let url = "https://issuer.example/results";
        let request = crate::document_extract::html_tables::TableRequest::parse(
            serde_json::json!({"mode": "read", "tableIndex": 0}),
        )
        .unwrap();
        for (caption, supported) in [
            ("USD: expenses in thousands, revenue in millions", false),
            ("USD in thousands or millions", false),
            ("USD in millions or trillions", false),
            ("USD millions", false),
            ("USD: expenses in millions, revenue in millions", true),
        ] {
            let html = format!("<table><caption>{caption}</caption><tr><td></td><td>Year ended December 31</td></tr><tr><td></td><td>2025</td></tr><tr><td>Revenue</td><td>$42</td></tr></table>");
            let page = url_table_output(url, url, 200, &html, &request).unwrap();
            let evidence = evidence_from_html_table(&page).unwrap();
            assert!(evidence.passage_text.contains(caption));
            assert_eq!(evidence.passage_text.contains("Table cell:"), supported);
            let mut registry = crate::agent::evidence::EvidenceRegistry::default();
            registry.register(&[evidence]);
            for (scale, expected) in [("thousand", false), ("million", supported)] {
                let answer =
                    format!("Revenue was $42 {scale} for the year ended December 31, 2025 [1].");
                assert_eq!(
                    registry.resolve_cited_answer(&answer).citations.len(),
                    usize::from(expected),
                    "{caption}: {answer}"
                );
            }
        }
    }

    #[test]
    fn registered_financial_table_evidence_binds_values_to_headers_and_declared_units() {
        let html = include_str!("../../fixtures/html/financial-tables.html").replacen(
            "</tbody>", "<tr><td>Number of employees</td><td>123</td><td>120</td><td>123</td><td>120</td></tr></tbody>", 1,
        );
        let url = "https://issuer.example/results";
        for (options, cropped) in [
            (
                serde_json::json!({ "mode": "read", "tableIndex": 0 }),
                false,
            ),
            (
                serde_json::json!({ "mode": "read", "tableIndex": 0, "rowOffset": 2, "rowLimit": 1 }),
                true,
            ),
            (
                serde_json::json!({ "mode": "read", "tableIndex": 0, "columnOffset": 1 }),
                true,
            ),
        ] {
            let request =
                crate::document_extract::html_tables::TableRequest::parse(options).unwrap();
            let page = url_table_output(url, url, 200, &html, &request).unwrap();
            let ev = evidence_from_html_table(&page).unwrap();
            let captured = ev.passage_text.clone();
            let mut registry = crate::agent::evidence::EvidenceRegistry::default();
            registry.register(&[ev]);
            for (claim, supported) in [
                ("Revenue was $60,801 million for the three months ended June 30, 2026", true),
                ("Revenue was $116,000 million for the six months ended June 30, 2026", true),
                ("Interest and other income was -$123 million for the three months ended June 30, 2026", true),
                ("Revenue was $60.801 billion for the three months ended June 30, 2026", true),
                ("Revenue was $60.801 million for the three months ended June 30, 2026", false),
                ("Revenue was $60,801 million for the six months ended June 30, 2026", false),
                ("Revenue was $60,801 million for the three months ended June 30, 2025", false),
                ("Interest and other income was $123 million for the three months ended June 30, 2026", false),
                ("EPS was $1.23 million for the three months ended June 30, 2026", false),
                ("Number of employees was $123 million for the three months ended June 30, 2026", false),
            ] {
                let result = registry.resolve_cited_answer(&format!("{claim} [1]."));
                let expected = supported && !cropped;
                assert_eq!(result.citations.len(), usize::from(expected), "{claim} cropped={cropped}, capture={captured}");
                if let Some(citation) = result.citations.first() {
                    let evidence = &citation.evidence;
                    assert!(evidence.excerpt.starts_with("Table cell:"));
                    let a = evidence.source_offset_start.unwrap() as usize;
                    let b = evidence.source_offset_end.unwrap() as usize;
                    assert_eq!(evidence.excerpt, captured.chars().skip(a).take(b-a).collect::<String>());
                    assert_eq!(evidence.metadata["sourceHash"], page["sourceHash"]);
                }
            }
        }
    }

    #[test]
    fn registered_financial_table_evidence_handles_filing_periods_and_accounting_basis() {
        let url = "https://www.sec.gov/Archives/edgar/data/2130357/000162828026074944/anthropicpbc-424b4.htm";
        // These are reconstructed HTML fixtures using the final prospectus's
        // reported figures and visible headers, not snapshots of the EDGAR DOM.
        let duration = "<tr><td></td><td colspan='3'>Year Ended December 31</td><td colspan='2'>Nine Months Ended September 30</td></tr>";
        let years = "<td>2023</td><td>2024</td><td>2025</td><td>2025</td><td>2026</td>";
        let revenue = format!("<table>{duration}<tr><td>(In millions)</td>{years}</tr><tr><td>Revenue</td><td>$41</td><td>$386</td><td>$4,585</td><td>$2,545</td><td>$33,242</td></tr></table>");
        let cash = "<table><tr><td></td><td colspan='3'>As of September 30, 2026</td></tr><tr><td>(In millions)</td><td>Actual</td><td>Pro Forma(1)</td><td>Pro Forma As Adjusted(2)</td></tr><tr><td>Cash, cash equivalents, and short-term investments</td><td>$131,845</td><td>$131,845</td><td>$232,351</td></tr></table>";
        // Here the visible unit note is a caption. Whether the actual filing's
        // separately rendered unit note is captured needs raw HTML verification.
        let flow = format!("<table><caption>(In millions)</caption>{duration}<tr><td></td>{years}</tr><tr><td>Net loss</td><td>$(1,531)</td><td>$(8,309)</td><td>$(41,965)</td><td>$(25,107)</td><td>$(104,039)</td></tr><tr><td>Net cash provided by (used in) operating activities</td><td>(1,627)</td><td>(5,692)</td><td>(2,637)</td><td>(2,024)</td><td>6,569</td></tr></table>");
        let request = crate::document_extract::html_tables::TableRequest::parse(
            serde_json::json!({"mode": "read", "tableIndex": 0}),
        )
        .unwrap();
        for (html, controls) in [
            (revenue.as_str(), &[
                ("Revenue was $33,242 million for the nine months ended September 30, 2026", true),
                ("Revenue was $33.242 million for the nine months ended September 30, 2026", false),
                ("Revenue was $33,242 million for the nine months ended September 30, 2025", false),
                ("Operating loss was $33,242 million for the nine months ended September 30, 2026", false),
                ("Revenue was $33,242 million for the year ended December 31, 2026", false),
            ][..]),
            (cash, &[
                ("Actual cash, cash equivalents, and short-term investments were $131,845 million as of September 30, 2026", true),
                ("Pro forma as adjusted cash, cash equivalents, and short-term investments were $232,351 million as of September 30, 2026", true),
                ("Actual cash, cash equivalents, and short-term investments were $232,351 million as of September 30, 2026", false),
            ][..]),
            (flow.as_str(), &[
                ("Net cash provided by (used in) operating activities was -$2,024 million for the nine months ended September 30, 2025", true),
                ("Net cash provided by (used in) operating activities was $6,569 million for the nine months ended September 30, 2026", true),
                ("Net cash provided by (used in) operating activities was $2,024 million for the nine months ended September 30, 2025", false),
                ("Net cash provided by (used in) operating activities was $6,569 million for the nine months ended September 30, 2025", false),
            ][..]),
        ] {
            let output = url_table_output(url, url, 200, html, &request).unwrap();
            let mut registry = crate::agent::evidence::EvidenceRegistry::default();
            registry.register(&[evidence_from_html_table(&output).unwrap()]);
            for &(claim, expected) in controls {
                let result = registry.resolve_cited_answer(&format!("{claim} [1]."));
                assert_eq!(result.citations.len(), usize::from(expected), "{claim}");
            }
        }
    }

    #[test]
    fn table_citations_handle_split_currency_and_adjacent_unit_notes() {
        let html = "<div>(In millions, except per share amounts)</div><div>(Unaudited)</div><div><table><tr><td></td><td colspan='2'>Three Months Ended June 30,</td><td colspan='2'>Six Months Ended June 30,</td></tr><tr><td></td><td colspan='2'>2026</td><td colspan='2'>2026</td></tr><tr><td>Revenue</td><td>$</td><td>60,801</td><td>$</td><td>117,111</td></tr></table></div>";
        let url = "https://issuer.example/results";
        let req = crate::document_extract::html_tables::TableRequest::parse(
            serde_json::json!({"mode":"read","tableIndex":0}),
        )
        .unwrap();
        let output = url_table_output(url, url, 200, html, &req).unwrap();
        assert_eq!(
            output["table"]["adjacentUnitNote"],
            "(In millions, except per share amounts)"
        );
        let changed = html.replace("In millions", "In billions");
        let changed_output = url_table_output(url, url, 200, &changed, &req).unwrap();
        assert_ne!(output["sourceHash"], changed_output["sourceHash"]);
        let intervening = html.replace("(Unaudited)", "Unrelated statement");
        let intervening_output = url_table_output(url, url, 200, &intervening, &req).unwrap();
        assert!(intervening_output["table"]["adjacentUnitNote"].is_null());
        for (page, correct) in [
            (output, true),
            (changed_output, false),
            (intervening_output, false),
        ] {
            let mut reg = crate::agent::evidence::EvidenceRegistry::default();
            reg.register(&[evidence_from_html_table(&page).unwrap()]);
            for (amount, duration, expected) in [
                ("60,801", "three", correct),
                ("117,111", "six", correct),
                ("117,111", "three", false),
                ("60,801", "six", false),
            ] {
                let answer=reg.resolve_cited_answer(&format!("Revenue was ${amount} million for the {duration} months ended June 30, 2026 [1]."));
                assert_eq!(
                    answer.citations.len(),
                    usize::from(expected),
                    "{amount} {duration}"
                );
            }
        }
    }

    #[test]
    fn url_table_result_keeps_structured_evidence_and_failed_fetches_prove_nothing() {
        let request = crate::document_extract::html_tables::TableRequest::parse(
            serde_json::json!({"mode":"read","tableIndex":0}),
        )
        .unwrap();
        let html = include_str!("../../fixtures/html/financial-tables.html");
        let result = url_table_output(
            "https://issuer.example/redirect",
            "https://issuer.example/results",
            200,
            html,
            &request,
        )
        .unwrap();
        assert_eq!(result["requestedUrl"], "https://issuer.example/redirect");
        assert_eq!(result["sourceUrl"], "https://issuer.example/results");
        assert!(
            result.get("text").is_none(),
            "structured capture is not an 8k prose excerpt"
        );
        let evidence = evidence_from_html_table(&result).unwrap();
        assert!(evidence.passage_text.contains("$60,801"));
        assert!(evidence.passage_text.contains("columnSpan"));
        assert!(evidence.passage_text.contains("cellDefaults"));
        assert_eq!(evidence.metadata["sourceHash"], result["sourceHash"]);
        for key in ["sourceHashScope", "rawHtmlHash"] {
            assert!(result[key].as_str().is_some_and(|value| !value.is_empty()));
            assert_eq!(evidence.metadata[key], result[key]);
        }
        assert_eq!(evidence.metadata["contentScope"], "structured_table_window");
        let failed = url_table_output(
            "https://issuer.example/results",
            "https://issuer.example/results",
            403,
            html,
            &request,
        )
        .unwrap();
        assert!(evidence_from_html_table(&failed).is_none());
    }

    #[tokio::test]
    async fn url_table_invalid_request_is_rejected_before_fetch() {
        let result = UrlFetchTool::new().execute(serde_json::json!({"url":"https://invalid.example", "table":{"mode":"read","tableIndex":0,"rowLimit":101}})).await;
        assert!(!result.success);
        assert!(result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("rowLimit"));
    }

    #[tokio::test]
    async fn url_table_request_cannot_bypass_documentation_domain_policy() {
        let result = UrlFetchTool::new()
            .execute(serde_json::json!({
                "url":"https://outside.invalid/results",
                "documentation":{"domains":["issuer.example"]},
                "table":{"mode":"list"}
            }))
            .await;
        assert!(!result.success);
        assert_eq!(
            result.error.as_deref(),
            Some("Documentation retrieval is limited to the requested domains within the existing web policy.")
        );
        assert!(
            !result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Request failed"),
            "policy must deny before a network request"
        );
    }

    #[test]
    fn url_fetch_decodes_html_entities_in_titles_and_passages() {
        let output = url_fetch_output(
            "https://example.com/england",
            "https://example.com/england",
            200,
            "<html><head><title>England&#039;s World Cup record</title></head><body><p>&ldquo;Don&rsquo;t stop&rdquo; at 130&deg;F is quoted here with enough supporting prose for extraction.</p></body></html>",
            Some("England record quoted"),
            None,
        );

        assert_eq!(output["title"], "England's World Cup record");
        assert!(output["text"]
            .as_str()
            .unwrap_or_default()
            .contains("“Don’t stop” at 130°F"));
    }

    #[test]
    fn url_fetch_evidence_keeps_the_captured_passage_and_focus() {
        let tool = UrlFetchTool::new();
        let result = ToolResult::ok(serde_json::json!({
            "requestedUrl": "https://example.com/report",
            "url": "https://example.com/report",
            "canonicalUrl": "https://example.com/canonical-report",
            "title": "Example report",
            "status": 200,
            "text": "The introduction is generic. England are priced at 5 to 1 to win."
        }));

        let evidence = tool.evidence_from_result(
            &serde_json::json!({ "focus": "England betting price" }),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].location, "https://example.com/canonical-report");
        assert!(evidence[0].passage_text.contains("introduction is generic"));
        assert!(evidence[0].excerpt.contains("5 to 1"));
    }

    #[test]
    fn documentation_requires_fetched_content_not_search_snippets() {
        assert!(!documentation_page_ready(
            &serde_json::json!({"snippet":"API v1 works", "fetchStatus":"failed"})
        ));
        assert!(!documentation_page_ready(
            &serde_json::json!({"status":200,"text":"Loading...","extraction":{"likelyJavascriptShell":true}})
        ));
        assert!(!documentation_page_ready(
            &serde_json::json!({"status":404,"text":"not found"})
        ));
        let page = serde_json::json!({"status":200,"url":"https://docs.example/v1","title":"API v1","text":"Exact documentation passage","documentation":{"requested":{"version":"1"},"versionCompatibility":"not_verified","retrievedAt":"2026-09-15T00:00:00Z"}});
        assert!(documentation_page_ready(&page));
        let evidence = evidence_from_web_page(&page, None, "test").unwrap();
        assert_eq!(
            evidence.metadata["documentation"]["requested"]["version"],
            "1"
        );
        assert_eq!(
            evidence.metadata["documentation"]["versionCompatibility"],
            "not_verified"
        );
    }

    #[tokio::test]
    async fn url_fetch_documentation_failures_name_the_cause_without_publishing_rejected_pages() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let readable = "<html><body><main><h1>Reference documentation</h1><p>The API returns a typed result with a stable identifier. Each response contains the requested resource fields and the current revision. This reference explains required inputs, supported optional fields, and the exact response structure for a successful request.</p></main></body></html>";
        for (status, body, expected_reason) in [
            (404, "<html><body>private-body-sentinel</body></html>", Some("the HTTP response was not successful")),
            (429, "<html><body>private-body-sentinel</body></html>", Some("the HTTP response was not successful")),
            (200, "<html><body></body></html>", Some("no readable text was extracted")),
            (200, "<html><body><div>Please enable JavaScript.</div><script>private-body-sentinel</script></body></html>", Some("possible JavaScript application shell")),
            (200, readable, None),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let bytes_read = socket.read(&mut request).await.unwrap();
                assert!(bytes_read > 0, "fixture must receive an HTTP request");
                let response = format!(
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            // The fixture is on loopback, so the project must approve it:
            // a documentation domain alone never reaches a private address.
            let tool = UrlFetchTool::with_web_access(Arc::new(
                super::super::web_access::WebAccess::approved_for_eval(&["127.0.0.1"], &[]),
            ));
            let input = serde_json::json!({
                "url": format!("http://{address}/private-url-sentinel"),
                "headers": {"X-Fixture": "private-header-sentinel"},
                "documentation": {"domains": ["127.0.0.1"]}
            });
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                tool.execute(input.clone()),
            )
            .await
            .unwrap();
            // Bounded, so a fetch that never connects fails here instead of
            // waiting on `accept` forever.
            tokio::time::timeout(std::time::Duration::from_secs(5), server)
                .await
                .expect("the fixture received a connection")
                .unwrap();
            if let Some(reason) = expected_reason {
                assert!(!result.success);
                assert!(result.output.is_none(), "rejected pages must not be published");
                assert!(tool.evidence_from_result(&input, &result).is_empty());
                let error = result.error.unwrap();
                assert!(error.contains(&format!("HTTP {status}")), "{error}");
                assert!(error.contains(reason), "{error}");
                assert!(error.len() < 400);
                assert!(!error.contains("sentinel") && !error.contains("http://"));
            } else {
                assert!(result.success, "{:?}", result.error);
                let page = tool_result_json(&result).unwrap();
                assert!(documentation_page_ready(&page));
                assert_eq!(page["canonicalUrl"], input["url"]);
                assert_eq!(page["documentation"]["requested"]["domains"][0], "127.0.0.1");
                let evidence = tool.evidence_from_result(&input, &result);
                assert_eq!(evidence.len(), 1);
                assert!(evidence[0].passage_text.contains("stable identifier"));
            }
        }
    }

    #[tokio::test]
    async fn stop_drops_pending_page_fetches_without_waiting_for_their_timeout() {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let press_stop = async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        };
        let fetches = until_stopped(Some(&stop), std::future::pending::<()>());
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(fetches, press_stop)
        })
        .await
        .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn web_research_evidence_skips_failed_pages() {
        let tool = WebResearchTool::new();
        let result = ToolResult::ok(
            serde_json::json!({
                "query": "current result",
                "provider": "test-search",
                "results": [
                    {
                        "url": "https://example.com/current",
                        "title": "Current result",
                        "status": 200,
                        "text": "The verified current result is available here."
                    },
                    {
                        "url": "https://example.com/blocked",
                        "title": "Blocked result",
                        "status": 403,
                        "text": "This response must not become evidence.",
                        "error": "HTTP 403"
                    }
                ]
            })
            .to_string(),
        );

        let evidence =
            tool.evidence_from_result(&serde_json::json!({ "query": "current result" }), &result);

        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].source_title, "Current result");
        assert_eq!(evidence[0].metadata["provider"], "test-search");
    }

    #[test]
    fn web_research_evidence_keeps_search_snippets_when_page_rendering_fails() {
        let tool = WebResearchTool::new();
        let result = ToolResult::ok(serde_json::json!({
            "query": "Wimbledon final odds",
            "provider": "test-search",
            "results": [{
                "url": "https://example.com/odds",
                "title": "Final odds",
                "status": 403,
                "snippet": "Jannik Sinner is listed at -376 for the Wimbledon final.",
                "error": "HTTP 403"
            }]
        }));

        let evidence = tool.evidence_from_result(
            &serde_json::json!({ "query": "Wimbledon final odds" }),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        assert!(evidence[0].passage_text.contains("-376"));
    }
}
