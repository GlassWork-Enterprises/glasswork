//! GlassWork policy adapter for the canonical GlassSlides tools.
//! One server belongs to one run. The SDK owns retained semantics; this
//! adapter owns filesystem scope, the changed-source guard, the format
//! extension, publication and durable audit.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use glassslides_agent::{
    SlidesOutputRef, SlidesToolAction, SlidesToolHost, SlidesToolIntent, SlidesToolLimits,
    SlidesToolServer, SlidesToolTrace, MAX_REFERENCE_BYTES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::evidence::EvidenceRecord;
use super::office_support::{extension_lower, OfficeToolContext};
use super::tool_gate::{AdmittedCall, PublicationRefusalCheck};
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::glass_slides::{SlidesDocument, SlidesRevision, MAX_SOURCE_BYTES};
use crate::security::sandbox::{FileOperation, FileSandbox};
use crate::storage::artifact_versions::{
    next_available_versioned_path, publish_artifact_with_validation, refuse_source_overwrite,
    ArtifactPublication,
};

pub type SharedSlidesServer = Arc<Mutex<SlidesToolServer<GlassWorkSlidesHost>>>;

pub struct GlassWorkSlidesHost {
    context: OfficeToolContext,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
    /// The call `GlassSlidesTool::execute` is running, as the gate judged
    /// it. Set only around the server call; a publication without one is
    /// refused.
    admitted: Option<AdmittedCall>,
}

pub fn server(
    sandbox: Arc<Mutex<FileSandbox>>,
    cwd: Option<String>,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
) -> SharedSlidesServer {
    Arc::new(Mutex::new(SlidesToolServer::with_session_id(
        GlassWorkSlidesHost {
            context: OfficeToolContext::new(sandbox, cwd),
            session_id,
            run_id: run_id.clone(),
            publications,
            admitted: None,
        },
        SlidesToolLimits::default(),
        run_id,
    )))
}

/// Read a regular file of at most `limit` bytes, refusing a larger one
/// before loading it.
fn read_at_most(path: &Path, limit: usize, what: &str) -> Result<Vec<u8>, String> {
    let refusal = || format!("{what} must be a regular file of at most {limit} bytes");
    // Type and size are checked before opening, because opening a FIFO for
    // reading blocks. The read stops one byte past the limit, so a file that
    // grew after the check is refused without being loaded whole.
    let metadata =
        std::fs::metadata(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(refusal());
    }
    let file = std::fs::File::open(path).map_err(|e| {
        format!(
            "Could not open {}: {}",
            path.display(),
            crate::utils::describe_read_error(&e)
        )
    })?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(refusal());
    }
    Ok(bytes)
}

impl GlassWorkSlidesHost {
    fn destination(&self, intent: &SlidesToolIntent) -> Result<PathBuf, String> {
        match (&intent.destination, &intent.source) {
            (Some(destination), _) => Ok(self.context.resolve(destination)),
            // The SDK asks hosts to name the output with the format's
            // extension: a PPTM package in a .pptx file versions as .pptm,
            // and an agreeing extension keeps its case.
            (None, Some(source)) => {
                let mut source = self.context.resolve(source);
                if let Some(format) = intent.format {
                    if extension_lower(&source).as_deref() != Some(format.extension()) {
                        source.set_extension(format.extension());
                    }
                }
                Ok(next_available_versioned_path(&source))
            }
            (None, None) => Err("save_pptx requires destination for a newly created deck".into()),
        }
    }
    fn read_source(&self, reference: &str) -> Result<Vec<u8>, String> {
        let path = self.context.resolve(reference);
        self.context.check(&path, FileOperation::Read)?;
        match extension_lower(&path).as_deref() {
            Some("pptx" | "pptm" | "potx") => {}
            Some("ppt") => return Err(super::office_support::LEGACY_PPT_HINT.into()),
            _ => return Err("open_pptx supports .pptx, .pptm and .potx sources".into()),
        }
        read_at_most(&path, MAX_SOURCE_BYTES, "A presentation source")
    }
    fn asset_path(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self.context.resolve(reference);
        self.context.check(&path, FileOperation::Read)?;
        if !matches!(
            extension_lower(&path).as_deref(),
            Some("png" | "jpg" | "jpeg")
        ) {
            return Err("Picture assets must use .png, .jpg or .jpeg".into());
        }
        Ok(path)
    }
}

impl SlidesToolHost for GlassWorkSlidesHost {
    fn authorize(&mut self, intent: &SlidesToolIntent) -> Result<(), String> {
        if let Some(source) = &intent.source {
            self.context
                .check(&self.context.resolve(source), FileOperation::Read)?;
        }
        for reference in &intent.asset_sources {
            self.asset_path(reference)?;
        }
        if intent.action == SlidesToolAction::Save {
            let destination = self.destination(intent)?;
            self.context.check(&destination, FileOperation::Write)?;
            if let Some(source) = &intent.source {
                refuse_source_overwrite(&self.context.resolve(source), &destination)?;
            }
        }
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.read_source(reference)
    }
    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        read_at_most(&self.asset_path(reference)?, max_bytes, "A picture asset")
    }
    fn write_output(
        &mut self,
        intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<SlidesOutputRef, String> {
        self.authorize(intent)?;
        if let (Some(source), Some(revision)) = (&intent.source, &intent.source_revision) {
            if &SlidesRevision::of(&self.read_source(source)?) != revision {
                return Err(
                    "The source file changed outside this run; open it again before saving".into(),
                );
            }
        }
        // The bytes being published, not the SDK's account of them, name the
        // format: the same rule pptx_edit enforces (pptm stays pptm, a potx
        // stays potx, a new deck is pptx).
        let document = SlidesDocument::open(bytes.to_vec())?;
        let destination = self.destination(intent)?;
        crate::ooxml::refuse_presentation_extension_mismatch(&document, &destination)?;
        let admitted = self
            .admitted
            .as_ref()
            .ok_or("Publication refused: no admitted tool call is running")?;
        // A version takes its source's mode: a private source stays private.
        let mode_source = intent
            .source
            .as_deref()
            .map(|source| self.context.resolve(source));
        let (published, ()) = publish_artifact_with_validation(
            &destination,
            ArtifactPublication::NewVersion,
            mode_source.as_deref(),
            |staging| std::fs::write(staging, bytes).map_err(|error| error.to_string()),
            |candidate| {
                self.publications.check(admitted, candidate)?;
                let encoded = serde_json::to_vec(&candidate.to_string_lossy())
                    .map_err(|error| error.to_string())?;
                if encoded.len() > MAX_REFERENCE_BYTES {
                    return Err(format!(
                        "The output path exceeds the GlassSlides {MAX_REFERENCE_BYTES}-byte reference limit"
                    ));
                }
                Ok(())
            },
        )?;
        Ok(SlidesOutputRef {
            reference: published.to_string_lossy().into_owned(),
            revision: document.revision().clone(),
        })
    }
    fn retain_draft(
        &mut self,
        id: &str,
        intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<bool, String> {
        let Some(run) =
            crate::conversation::store::get_run(&self.run_id).map_err(|e| e.to_string())?
        else {
            return Ok(false);
        };
        let root = crate::storage::db::app_data_dir().ok_or("Draft storage is unavailable")?;
        let source = intent
            .source
            .as_deref()
            .map(|source| self.context.resolve(source));
        super::document_drafts::retain_pptx(
            &root,
            &run.thread_id,
            &self.run_id,
            id,
            source.as_deref().and_then(Path::to_str),
            bytes,
        )?;
        Ok(true)
    }
    fn record_trace(&mut self, trace: &SlidesToolTrace) -> Result<(), String> {
        if trace.tool == "save_pptx" && trace.result["completion_state"] == "saved" {
            if let (Some(id), Some(hash)) = (
                trace.request["pptx_id"].as_str(),
                trace.result["revision"]["content_hash"].as_str(),
            ) {
                super::document_drafts::mark_pptx_published(&self.run_id, id, hash)?;
            }
        }

        let details = serde_json::to_string(&json!({ "run_id": self.run_id, "trace": trace }))
            .map_err(|e| e.to_string())?;
        crate::storage::trust_store::save_audit_entry(
            &self.session_id,
            &trace.tool,
            "GlassSlides canonical tool",
            if trace.result.get("error").is_some() {
                "Failed"
            } else {
                "Completed"
            },
            Some(&details),
        )
        .map_err(|e| format!("Could not persist GlassSlides trace: {e}"))
    }
}

/// GlassWork's destination policy, which the SDK leaves to its host.
const SAVE_POLICY: &str = " GlassWork defaults to the next sibling version of the source, \
    named with the extension the package format names; requires a destination for a created \
    deck; refuses a destination whose extension disagrees with the package format; and never \
    overwrites an existing file or the source.";

/// The SDK owns each tool's description and schema; this adapter forwards them.
fn catalog_entry(name: &str) -> Value {
    glassslides_agent::tool_catalog()
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == name).cloned())
        .expect("registered canonical GlassSlides tool")
}

pub struct GlassSlidesTool {
    name: &'static str,
    description: String,
    server: SharedSlidesServer,
}
impl GlassSlidesTool {
    pub fn new(name: &'static str, server: SharedSlidesServer) -> Self {
        let mut description = catalog_entry(name)["description"]
            .as_str()
            .expect("canonical GlassSlides description")
            .to_string();
        if name == "save_pptx" {
            description.push_str(SAVE_POLICY);
        }
        Self {
            name,
            description,
            server,
        }
    }
    /// The SDK's typed intent, read from the retained handle: the model's
    /// request names a pptx_id, never the source path behind it.
    fn source_intent(&self, input: &Value) -> Option<SlidesToolIntent> {
        self.server.lock().intent_for(self.name, input).ok()
    }
}

/// Each render record's PNG leaves the text the model reads and rides as an
/// image attachment, as GlassPDF renders do (glass_pdf_tools.rs
/// `attach_render`): base64 in the text spends context on bytes the model
/// cannot see, and the history bound then cuts text_fit and warnings.
fn attach_renders(value: &mut Value) -> Option<Vec<crate::llm::ImageContent>> {
    let images: Vec<_> = value
        .get_mut("items")?
        .as_array_mut()?
        .iter_mut()
        .filter_map(|item| {
            let png = item.get_mut("png")?.as_object_mut()?;
            let data = png.remove("base64")?.as_str()?.to_string();
            let media_type = png.get("media_type")?.as_str()?.to_string();
            png.insert("attached".into(), json!(true));
            Some(crate::llm::ImageContent { media_type, data })
        })
        .collect();
    (!images.is_empty()).then_some(images)
}

#[async_trait]
impl Tool for GlassSlidesTool {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters_schema(&self) -> Value {
        catalog_entry(self.name)["inputSchema"].clone()
    }
    fn category(&self) -> ToolCategory {
        if matches!(self.name, "apply_pptx_edits" | "save_pptx") {
            ToolCategory::Write
        } else {
            ToolCategory::Read
        }
    }
    fn side_effects(&self) -> &str {
        if self.name == "save_pptx" {
            "Publishes a new versioned PPTX, PPTM or POTX and records its audit trace."
        } else if self.name == "apply_pptx_edits" {
            "Retains exact edited bytes and a private conversation recovery receipt before acknowledging edits; publishes no file. Records its audit trace."
        } else {
            "Retains run-scoped deck state and records its audit trace."
        }
    }
    fn intent(&self, input: &Value) -> ToolIntent {
        let mut intent = ToolIntent::new(self.category());
        if let Some(core) = self.source_intent(input) {
            if let Some(source) = &core.source {
                intent = intent.touching(source, FileOperation::Read);
            }
            for asset in &core.asset_sources {
                intent = intent.touching(asset, FileOperation::Read);
            }
            if core.action == SlidesToolAction::Save {
                if let Ok(destination) = self.server.lock().host().destination(&core) {
                    intent = intent.touching(destination.to_string_lossy(), FileOperation::Write);
                }
            }
        }
        intent
    }
    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "invalid GlassSlides request",
            markers: &["\"code\":\"invalid_request\""],
            recovery_hint: "Open with open_pptx, then copy its pptx_id/revision into the generated inspect/apply/verify/save schemas; do not guess stale anchors or fields.",
            preserve_original: true,
        })
    }
    async fn execute(&self, input: Value) -> ToolResult {
        if let Some(error) = super::office_support::misplaced_inspect_request(self.name, &input) {
            return ToolResult::error(error);
        }
        // Captured before the call runs: the input the gate judged.
        let admitted = AdmittedCall::of(self, &input);
        let server = self.server.clone();
        let name = self.name;
        let response = tokio::task::spawn_blocking(move || {
            let mut server = server.lock();
            server.host_mut().admitted = Some(admitted);
            let response = server.call(name, input);
            server.host_mut().admitted = None;
            response
        })
        .await;
        match response {
            Ok(Ok(mut value)) => {
                // The common artifact watcher consumes a top-level path; the SDK
                // result stays available as output.reference for portable replay.
                if let Some(path) = value.pointer("/output/reference").cloned() {
                    value["path"] = path;
                }
                let images = attach_renders(&mut value);
                ToolResult::ok(value).with_images(images)
            }
            Ok(Err(error)) => ToolResult::error(
                serde_json::to_string(&error).unwrap_or_else(|_| error.message.clone()),
            ),
            Err(error) => ToolResult::error(format!("GlassSlides worker failed: {error}")),
        }
    }
    /// Citable slide objects from an inspection page: every record with
    /// text and an object anchor (`shapes` and `find` pages), keyed the way
    /// document_read's slides evidence is.
    fn evidence_from_result(&self, input: &Value, result: &ToolResult) -> Vec<EvidenceRecord> {
        if self.name != "inspect_pptx" || !result.success {
            return Vec::new();
        }
        let Some(source) = self.source_intent(input).and_then(|intent| intent.source) else {
            return Vec::new();
        };
        let Ok(body) = serde_json::from_str::<Value>(result.output.as_deref().unwrap_or("")) else {
            return Vec::new();
        };
        let Some(items) = body["items"].as_array() else {
            return Vec::new();
        };
        let title = Path::new(&source).file_name().map_or_else(
            || source.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        items
            .iter()
            .filter_map(|item| {
                let text = item["text"].as_str()?;
                let part = item["anchor"]["part"].as_str()?;
                let shape_id = item["anchor"]["shape_id"].as_str()?;
                let mut evidence = EvidenceRecord::captured(
                    "document",
                    &title,
                    &source,
                    text,
                    None,
                    json!({"path": source, "documentType": "slides", "revision": body["revision"],
                        "documentPart": part, "shapeId": shape_id}),
                )?;
                evidence.anchor_kind = Some("slides".into());
                // Only a find hit carries its slide's position; a part name
                // is not one.
                evidence.anchor_label = Some(match item["slide_index"].as_u64() {
                    Some(index) => format!("Slide {} object", index + 1),
                    None => "Slide object".into(),
                });
                Some(evidence)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tool_gate::{ToolGate, ToolGateDecision};
    use super::super::types::PermissionMode;
    use super::*;
    use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};
    use std::collections::BTreeSet;

    const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
    const PNG: &[u8] = include_bytes!("../../icons/64x64.png");
    const PPTX_MAIN: &str =
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
    const PPTM_MAIN: &str = "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml";
    const POTX_MAIN: &str =
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml";

    struct Fixture {
        dir: tempfile::TempDir,
        source: PathBuf,
        server: SharedSlidesServer,
        session_id: String,
    }

    fn setup() -> Fixture {
        setup_with_policy(
            PermissionMode::Auto,
            Arc::new(Mutex::new(crate::security::TrustManager::new())),
        )
    }

    fn setup_with_policy(
        mode: PermissionMode,
        trust: Arc<Mutex<crate::security::TrustManager>>,
    ) -> Fixture {
        setup_for_run(mode, trust, uuid::Uuid::new_v4().to_string())
    }

    /// A server for run `run_id`, whose handles that id namespaces.
    fn setup_for_run(
        mode: PermissionMode,
        trust: Arc<Mutex<crate::security::TrustManager>>,
        run_id: String,
    ) -> Fixture {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("deck.pptx");
        std::fs::write(&source, REPORT).unwrap();
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let session_id = uuid::Uuid::new_v4().to_string();
        let publications = Arc::new(PublicationRefusalCheck::new(
            super::super::config::AgentConfig {
                permission_mode: Some(mode),
                working_directory: Some(dir.path().to_string_lossy().into()),
                ..Default::default()
            },
            session_id.clone(),
            trust,
            sandbox.clone(),
        ));
        let server = server(
            sandbox,
            Some(dir.path().to_string_lossy().into()),
            session_id.clone(),
            run_id,
            publications,
        );
        Fixture {
            dir,
            source,
            server,
            session_id,
        }
    }

    fn gate(mode: PermissionMode, trust: Arc<Mutex<crate::security::TrustManager>>) -> ToolGate {
        ToolGate::for_test(
            super::super::config::AgentConfig {
                permission_mode: Some(mode),
                ..Default::default()
            },
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        )
    }

    async fn call(server: &SharedSlidesServer, name: &'static str, input: Value) -> Value {
        let result = GlassSlidesTool::new(name, server.clone())
            .execute(input)
            .await;
        assert!(result.success, "{name}: {:?}", result.error);
        let value: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert!(value.get("audit_error").is_none(), "{value}");
        value
    }

    #[tokio::test]
    async fn misplaced_inspect_request_names_generic_tool_without_reading_or_masking_validation() {
        let f = setup();
        let tool = GlassSlidesTool::new("inspect_pptx", f.server.clone());
        let result = tool
            .execute(json!({"target":"/missing/file.pptx", "request":{"type":"verify"}}))
            .await;
        assert!(!result.success);
        assert!(result.output.is_none());
        let error: Value = serde_json::from_str(&result.error.unwrap()).unwrap();
        assert_eq!(error["code"], "invalid_request");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("tool named `inspect`"), "{message}");
        assert!(
            message.contains(
                r#"{"target":"/absolute/path/to/file.pptx","request":{"type":"verify"}}"#
            ),
            "{message}"
        );
        let canonical = json!({"pptx_id":"missing", "revision":"missing", "query":{"kind":"deck"}});
        let expected = serde_json::to_string(
            &f.server
                .lock()
                .call("inspect_pptx", canonical.clone())
                .unwrap_err(),
        )
        .unwrap();
        assert_eq!(
            tool.execute(canonical).await.error.as_deref(),
            Some(expected.as_str())
        );
    }

    /// Each slide render's PNG rides as an image attachment, not base64 in
    /// the text the model reads (live L27: the text bound then cut
    /// text_fit and warnings).
    #[tokio::test]
    async fn a_render_is_attached_as_an_image_not_text() {
        let f = setup();
        let opened = call(&f.server, "open_pptx", json!({"source": f.source})).await;
        let result = GlassSlidesTool::new("inspect_pptx", f.server.clone())
            .execute(
                json!({"pptx_id": opened["pptx_id"], "revision": opened["revision"],
                "query": {"kind": "render", "png_width": 320}}),
            )
            .await;
        assert!(result.success, "{:?}", result.error);
        let output = result.output.as_deref().unwrap();
        assert!(!output.contains("base64"), "{output}");
        let value: Value = serde_json::from_str(output).unwrap();
        let items = value["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "both slides render");
        for item in items {
            assert_eq!(item["png"]["attached"], true, "{item}");
            assert!(item.get("text_fit").is_some() && item.get("warnings").is_some());
        }
        let images = result.images.expect("the renders attached");
        assert_eq!(images.len(), items.len());
        assert!(images.iter().all(|image| image.media_type == "image/png"));
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD
            .decode(&images[0].data)
            .unwrap();
        assert!(png.starts_with(b"\x89PNG"));
    }

    async fn refusal(server: &SharedSlidesServer, name: &'static str, input: Value) -> String {
        let result = GlassSlidesTool::new(name, server.clone())
            .execute(input)
            .await;
        assert!(!result.success, "{name} succeeded: {:?}", result.output);
        result.error.unwrap()
    }

    /// The first editable text object on the first slide.
    async fn title_anchor(server: &SharedSlidesServer, opened: &Value) -> Value {
        let shapes = call(
            server,
            "inspect_pptx",
            json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"],
            "query":{"kind":"shapes","slide_part":"ppt/slides/slide1.xml"}}),
        )
        .await;
        shapes["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|shape| shape["editable_text"] == true)
            .unwrap()["anchor"]
            .clone()
    }

    async fn retitle(server: &SharedSlidesServer, opened: &Value, text: &str) -> Value {
        let anchor = title_anchor(server, opened).await;
        call(
            server,
            "apply_pptx_edits",
            json!({"pptx_id":opened["pptx_id"],"transaction":{"base_revision":opened["revision"],
                "edits":[{"op":"set_text","anchor":anchor,"text":text}]}}),
        )
        .await
    }

    /// report.pptx under `name` with its presentation content type replaced.
    fn repackaged(dir: &Path, name: &str, content_type: &str) -> PathBuf {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(REPORT)).unwrap();
        let content_types = crate::ooxml::zip_text(&mut archive, "[Content_Types].xml").unwrap();
        assert!(content_types.contains(PPTX_MAIN));
        let report = dir.join("report-source.pptx");
        std::fs::write(&report, REPORT).unwrap();
        let path = dir.join(name);
        crate::ooxml::rewrite_zip_with_replacements(
            &report,
            &path,
            std::collections::BTreeMap::from([(
                "[Content_Types].xml".to_string(),
                content_types.replace(PPTX_MAIN, content_type).into_bytes(),
            )]),
        )
        .unwrap();
        path
    }

    /// Tool-operation rows only: trust and gate admission are not executions.
    fn audit_rows(session_id: &str) -> Vec<(String, String, String)> {
        crate::storage::db::with_db(|conn| {
            let mut statement = conn.prepare(
                "SELECT tool_name, decision, details FROM trust_audit WHERE session_id = ?1 AND decision IN ('Completed', 'Failed') ORDER BY id",
            )?;
            let rows = statement
                .query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap()
    }

    #[test]
    fn admission_rows_are_not_tool_operation_rows() {
        let fixture = setup();
        for (action, decision, details) in [
            ("synthetic trust", "Allowed", None),
            ("initial_admission", "gate:needs_approval", None),
            ("approved_admission", "gate:allowed", None),
            ("synthetic operation", "Completed", Some("{}")),
        ] {
            crate::storage::trust_store::save_audit_entry(
                &fixture.session_id,
                "save_pptx",
                action,
                decision,
                details,
            )
            .unwrap();
        }
        assert_eq!(
            audit_rows(&fixture.session_id),
            vec![("save_pptx".into(), "Completed".into(), "{}".into())]
        );
    }

    #[tokio::test]
    async fn canonical_tools_edit_real_bytes_replay_and_publish_with_durable_audit() {
        let Fixture {
            dir,
            source,
            server,
            session_id,
        } = setup();
        let opened = call(&server, "open_pptx", json!({"source":source})).await;
        assert_eq!(opened["deck"]["format"], "pptx");
        let edited = retitle(&server, &opened, "Verified revision").await;
        assert_ne!(edited["revision"], opened["revision"]);
        assert_eq!(std::fs::read(&source).unwrap(), REPORT);
        let verified = call(
            &server,
            "verify_pptx_edits",
            json!({"pptx_id":opened["pptx_id"],"revision":edited["revision"]}),
        )
        .await;
        assert_eq!(verified["semantic_verified"], true);
        assert_eq!(verified["rendered_verified"], false);
        let save_input = json!({"pptx_id":opened["pptx_id"],"revision":edited["revision"]});
        let intent = GlassSlidesTool::new("save_pptx", server.clone()).intent(&save_input);
        assert!(intent
            .paths
            .iter()
            .any(|path| path.operation == FileOperation::Write
                && path.path.ends_with("deck_v02.pptx")));
        let saved = call(&server, "save_pptx", save_input).await;
        let output = saved["path"].as_str().unwrap();
        assert_eq!(saved["output"]["reference"], output);
        assert!(output.ends_with("deck_v02.pptx"));
        let written = SlidesDocument::open(std::fs::read(output).unwrap()).unwrap();
        assert_eq!(written.descriptor().slides[0].title, "Verified revision");
        assert_eq!(
            serde_json::to_value(written.revision()).unwrap(),
            saved["revision"]
        );
        assert_eq!(std::fs::read(&source).unwrap(), REPORT);

        // Every call left a durable row with its versioned trace; a refused
        // call is recorded as failed.
        assert!(
            !GlassSlidesTool::new("inspect_pptx", server.clone())
                .execute(json!({"pptx_id":"pptx-unknown","revision":opened["revision"],"query":{"kind":"deck"}}))
                .await
                .success
        );
        let rows = audit_rows(&session_id);
        let tools: Vec<_> = rows
            .iter()
            .map(|(tool, decision, _)| (tool.as_str(), decision.as_str()))
            .collect();
        assert_eq!(
            tools,
            [
                ("open_pptx", "Completed"),
                ("inspect_pptx", "Completed"),
                ("apply_pptx_edits", "Completed"),
                ("verify_pptx_edits", "Completed"),
                ("save_pptx", "Completed"),
                ("inspect_pptx", "Failed"),
            ]
        );
        let apply: Value = serde_json::from_str(&rows[2].2).unwrap();
        assert_eq!(apply["trace"]["contract_version"], 1);
        assert_eq!(apply["trace"]["result"]["revision"], edited["revision"]);

        // The persisted apply request alone replays: a server for the same
        // run reopens the source and reproduces the edited revision.
        let replay = server_for_replay(&dir, &session_id, &server);
        call(&replay, "open_pptx", json!({"source":source})).await;
        let replayed = call(
            &replay,
            "apply_pptx_edits",
            apply["trace"]["request"].clone(),
        )
        .await;
        assert_eq!(replayed["revision"], edited["revision"]);
    }

    /// A second server for the run `server` belongs to, as a replay harness
    /// would build one: same run id, so handles name the same decks.
    fn server_for_replay(
        dir: &tempfile::TempDir,
        session_id: &str,
        server: &SharedSlidesServer,
    ) -> SharedSlidesServer {
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let publications = Arc::new(PublicationRefusalCheck::new(
            Default::default(),
            session_id.into(),
            Arc::new(Mutex::new(crate::security::TrustManager::new())),
            sandbox.clone(),
        ));
        super::server(
            sandbox,
            Some(dir.path().to_string_lossy().into()),
            session_id.into(),
            server.lock().session_id().into(),
            publications,
        )
    }

    #[tokio::test]
    async fn stale_sources_and_source_aliases_refuse_before_publication() {
        let Fixture {
            dir,
            source,
            server,
            ..
        } = setup();
        let opened = call(&server, "open_pptx", json!({"source":source})).await;
        let save = |destination: Value| json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"],"destination":destination});
        // The source itself, a lexical alias and, on unix, a symlink alias.
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let aliases = vec![source.clone(), dir.path().join("sub/../deck.pptx")];
        #[cfg(unix)]
        let aliases = {
            let link = dir.path().join("link.pptx");
            std::os::unix::fs::symlink(&source, &link).unwrap();
            [aliases, vec![link]].concat()
        };
        for alias in aliases {
            let error = refusal(&server, "save_pptx", save(json!(alias))).await;
            assert!(error.contains("overwrite the source"), "{alias:?}: {error}");
        }
        assert_eq!(std::fs::read(&source).unwrap(), REPORT);
        std::fs::write(&source, b"External update").unwrap();
        let error = refusal(
            &server,
            "save_pptx",
            json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"]}),
        )
        .await;
        assert!(error.contains("changed outside"), "{error}");
        assert!(!dir.path().join("deck_v02.pptx").exists());
    }

    /// PowerPoint refuses a file whose extension disagrees with its content
    /// type, and nothing here converts formats: every save keeps the
    /// package's extension, and a refused save writes nothing.
    #[tokio::test]
    async fn saves_keep_the_extension_the_package_format_names() {
        let Fixture { dir, server, .. } = setup();
        let macro_deck = repackaged(dir.path(), "macro.pptm", PPTM_MAIN);
        let template = repackaged(dir.path(), "brand.potx", POTX_MAIN);
        let misnamed = repackaged(dir.path(), "misnamed.pptx", PPTM_MAIN);
        let upper = repackaged(dir.path(), "UPPER.PPTX", PPTX_MAIN);
        let open = |source: &Path| json!({"source":source});
        let save = |opened: &Value, destination: Option<PathBuf>| {
            let mut input = json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"]});
            if let Some(destination) = destination {
                input["destination"] = json!(destination);
            }
            input
        };
        let refused = [
            (
                &macro_deck,
                "macro-out.pptx",
                "requires the .pptm extension",
            ),
            (&template, "brand-out.pptx", "requires the .potx extension"),
            (
                &misnamed,
                "misnamed-out.pptx",
                "requires the .pptm extension",
            ),
        ];
        for (source, destination, message) in refused {
            let opened = call(&server, "open_pptx", open(source)).await;
            let destination = dir.path().join(destination);
            let error = refusal(
                &server,
                "save_pptx",
                save(&opened, Some(destination.clone())),
            )
            .await;
            assert!(error.contains(message), "{source:?}: {error}");
            assert!(!destination.exists(), "{destination:?} was published");
        }
        let accepted = [
            (&macro_deck, None, "macro_v02.pptm", "pptm"),
            (&template, None, "brand_v02.potx", "potx"),
            (&misnamed, Some("renamed.pptm"), "renamed.pptm", "pptm"),
            // The default version of a misnamed source takes the format's
            // extension, an agreeing one keeps its case, and the gate is
            // shown the name that is published.
            (&misnamed, None, "misnamed_v02.pptm", "pptm"),
            (&upper, None, "UPPER_v02.PPTX", "pptx"),
        ];
        for (source, destination, name, format) in accepted {
            let opened = call(&server, "open_pptx", open(source)).await;
            let input = save(&opened, destination.map(|name| dir.path().join(name)));
            let intent = GlassSlidesTool::new("save_pptx", server.clone()).intent(&input);
            assert!(
                intent.paths.iter().any(|path| path.operation == FileOperation::Write
                    && path.path.ends_with(name)),
                "{name}: {:?}",
                intent.paths
            );
            let saved = call(&server, "save_pptx", input).await;
            assert!(saved["path"].as_str().unwrap().ends_with(name), "{saved}");
            assert_eq!(saved["format"], format);
        }

        // A created deck has no source to version: it needs a destination,
        // and that destination is .pptx.
        let created = call(
            &server,
            "open_pptx",
            json!({"create":{"slides":[{"title":"New deck"}]}}),
        )
        .await;
        let error = refusal(&server, "save_pptx", save(&created, None)).await;
        assert!(error.contains("requires destination"), "{error}");
        let error = refusal(
            &server,
            "save_pptx",
            save(&created, Some(dir.path().join("new.pptm"))),
        )
        .await;
        assert!(error.contains("requires the .pptx extension"), "{error}");
        assert!(!dir.path().join("new.pptm").exists());
        call(
            &server,
            "save_pptx",
            save(&created, Some(dir.path().join("new.pptx"))),
        )
        .await;
    }

    #[tokio::test]
    async fn sources_must_be_presentations_inside_the_byte_limit() {
        let Fixture { dir, server, .. } = setup();
        // A legacy .ppt gets the conversion; other formats the format list.
        for (name, expected) in [
            ("deck.ppt", "save it as .pptx"),
            ("deck.docx", ".pptx, .pptm and .potx"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, REPORT).unwrap();
            let error = refusal(&server, "open_pptx", json!({"source":path})).await;
            assert!(error.contains(expected), "{error}");
        }
        let oversized = dir.path().join("oversized.pptx");
        std::fs::File::create(&oversized)
            .unwrap()
            .set_len(MAX_SOURCE_BYTES as u64 + 1)
            .unwrap();
        let error = refusal(&server, "open_pptx", json!({"source":oversized})).await;
        assert!(
            error.contains(&format!("at most {MAX_SOURCE_BYTES} bytes")),
            "{error}"
        );
        let folder = dir.path().join("folder.pptx");
        std::fs::create_dir(&folder).unwrap();
        let error = refusal(&server, "open_pptx", json!({"source":folder})).await;
        assert!(error.contains("regular file"), "{error}");
    }

    /// The model names a handle; the source behind it reaches the sandbox
    /// and resource policy from the retained intent, and raw `_host_paths`
    /// a request carries cannot stand in for it.
    #[tokio::test]
    async fn retained_sources_reach_the_policy_gate_whatever_the_request_claims() {
        let Fixture {
            dir: _dir,
            source,
            server,
            ..
        } = setup();
        let opened = call(&server, "open_pptx", json!({"source":source})).await;
        let requests = [
            ("open_pptx", json!({"source":source})),
            (
                "inspect_pptx",
                json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"],"query":{"kind":"deck"}}),
            ),
            (
                "apply_pptx_edits",
                json!({"pptx_id":opened["pptx_id"],"transaction":{"base_revision":opened["revision"],"edits":[]}}),
            ),
            (
                "verify_pptx_edits",
                json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"]}),
            ),
            (
                "save_pptx",
                json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"]}),
            ),
        ];
        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        trust
            .lock()
            .add_resource_policy(
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Deny,
                source.to_string_lossy().into(),
            )
            .unwrap();
        let gate = gate(PermissionMode::Auto, trust);
        for (name, request) in requests {
            let tool = GlassSlidesTool::new(name, server.clone());
            let intent = tool.intent(&request);
            assert!(
                intent
                    .paths
                    .iter()
                    .any(|path| path.path == source.to_string_lossy()
                        && path.operation == FileOperation::Read),
                "{name} hid its source"
            );
            let mut forged = request.clone();
            forged["_host_paths"] = json!(["allowed.pptx"]);
            assert!(
                matches!(
                    gate.decision(&tool, &forged, &intent),
                    ToolGateDecision::Denied(_)
                ),
                "{name} passed a denied source"
            );
        }
        // An unknown handle names no path, and the call refuses.
        let tool = GlassSlidesTool::new("inspect_pptx", server.clone());
        let unknown =
            json!({"pptx_id":"pptx-unknown","revision":opened["revision"],"query":{"kind":"deck"}});
        assert!(tool.intent(&unknown).paths.is_empty());
        assert!(!tool.execute(unknown).await.success);
    }

    #[tokio::test]
    async fn picture_assets_reach_read_policy_and_publish_their_exact_bytes() {
        let Fixture {
            dir,
            source,
            server,
            ..
        } = setup();
        let picture = dir.path().join("chart.png");
        std::fs::write(&picture, PNG).unwrap();
        let opened = call(&server, "open_pptx", json!({"source":source})).await;
        let insert = |source_ref: &Path| {
            json!({"pptx_id":opened["pptx_id"],"transaction":{"base_revision":opened["revision"],
                "edits":[{"op":"insert_image_from_asset","part":"ppt/slides/slide2.xml",
                    "rect":{"x":10.0,"y":10.0,"width":40.0,"height":40.0,"rotation":0.0},
                    "source_ref":source_ref,"alt_text":"Revenue chart"}]}})
        };
        let input = insert(&picture);
        let tool = GlassSlidesTool::new("apply_pptx_edits", server.clone());
        let intent = tool.intent(&input);
        assert!(intent
            .paths
            .iter()
            .any(|p| p.path == picture.to_string_lossy() && p.operation == FileOperation::Read));
        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        trust
            .lock()
            .add_resource_policy(
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Deny,
                picture.to_string_lossy().into(),
            )
            .unwrap();
        assert!(matches!(
            gate(PermissionMode::Auto, trust).decision(&tool, &input, &intent),
            ToolGateDecision::Denied(_)
        ));
        // A secret-like path fails in the host before any read, a non-picture
        // extension is refused, and neither commits an edit.
        let secret = dirs::home_dir().unwrap().join(".ssh").join(format!(
            "glasswork-denied-slides-fixture-{}.png",
            uuid::Uuid::new_v4()
        ));
        let error = refusal(&server, "apply_pptx_edits", insert(&secret)).await;
        assert!(error.contains("Access denied"), "{error}");
        let error = refusal(&server, "apply_pptx_edits", insert(&source)).await;
        assert!(error.contains(".png, .jpg or .jpeg"), "{error}");
        // The SDK's byte allowance is enforced before the picture is loaded.
        let error = server
            .lock()
            .host_mut()
            .resolve_asset(picture.to_str().unwrap(), PNG.len() - 1)
            .unwrap_err();
        assert!(error.contains("regular file of at most"), "{error}");
        let edited = call(&server, "apply_pptx_edits", input).await;
        assert_eq!(edited["edit_assets"][0]["byte_count"], PNG.len());
        let destination = dir.path().join("pictured.pptx");
        call(&server, "save_pptx", json!({"pptx_id":opened["pptx_id"],"revision":edited["revision"],"destination":destination})).await;
        let mut package = zip::ZipArchive::new(std::fs::File::open(&destination).unwrap()).unwrap();
        let embedded = (0..package.len()).any(|index| {
            let mut file = package.by_index(index).unwrap();
            let mut bytes = Vec::new();
            file.name().unwrap().starts_with("ppt/media/")
                && file.read_to_end(&mut bytes).is_ok()
                && bytes == PNG
        });
        assert!(embedded, "the saved deck does not hold the picture's bytes");
        assert_eq!(std::fs::read(&source).unwrap(), REPORT);
        assert_eq!(std::fs::read(&picture).unwrap(), PNG);
    }

    /// The SDK authorizes before it resolves or writes, but each host entry
    /// point checks the sandbox itself: a host is not trusted to be called
    /// in order. Each refusal names the sandbox, not a later failure.
    #[test]
    fn every_host_entry_point_refuses_a_secret_path_itself() {
        let Fixture {
            dir: _dir,
            source,
            server,
            ..
        } = setup();
        let secret = |extension: &str| {
            dirs::home_dir().unwrap().join(".ssh").join(format!(
                "glasswork-denied-slides-fixture-{}.{extension}",
                uuid::Uuid::new_v4()
            ))
        };
        let intent = |action, asset_sources, destination: Option<&PathBuf>| SlidesToolIntent {
            action,
            source: Some(source.to_string_lossy().into()),
            asset_sources,
            source_revision: None,
            destination: destination.map(|path| path.to_string_lossy().into()),
            format: None,
        };
        let mut server = server.lock();
        let host = server.host_mut();
        let deck = secret("pptx");
        let error = host.resolve_source(deck.to_str().unwrap()).unwrap_err();
        assert!(error.contains("Access denied"), "resolve_source: {error}");
        let picture = secret("png").to_string_lossy().into_owned();
        let error = host
            .authorize(&intent(SlidesToolAction::Apply, vec![picture], None))
            .unwrap_err();
        assert!(error.contains("Access denied"), "authorize: {error}");
        let error = host
            .write_output(
                &intent(SlidesToolAction::Save, Vec::new(), Some(&deck)),
                REPORT,
            )
            .unwrap_err();
        assert!(error.contains("Access denied"), "write_output: {error}");
        assert!(!deck.exists());
    }

    #[tokio::test]
    async fn save_refuses_a_denied_candidate_after_the_default_name_is_taken() {
        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        let Fixture {
            dir,
            source,
            server,
            ..
        } = setup_with_policy(PermissionMode::Auto, trust.clone());
        let opened = call(&server, "open_pptx", json!({"source":source})).await;
        let occupied = dir.path().join("deck_v02.pptx");
        let denied = dir.path().join("deck_v03.pptx");
        trust
            .lock()
            .add_resource_policy(
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Deny,
                denied.to_string_lossy().into(),
            )
            .unwrap();
        let gate = gate(PermissionMode::Auto, trust);
        let save = GlassSlidesTool::new("save_pptx", server.clone());
        let input = json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"]});
        assert!(matches!(
            gate.decision(&save, &input, &save.intent(&input)),
            ToolGateDecision::Allowed
        ));
        // Another writer takes the predicted name after the call passed the
        // gate; the candidate the allocator falls back to is denied.
        std::fs::write(&occupied, b"Other writer's version").unwrap();
        let error = refusal(&server, "save_pptx", input).await;
        assert!(error.contains("Publication to"), "{error}");
        assert!(!denied.exists());
        assert_eq!(std::fs::read(&occupied).unwrap(), b"Other writer's version");
        assert_eq!(std::fs::read(&source).unwrap(), REPORT);
    }

    /// The core operation tags, read from the core's own generated schema.
    fn core_operation_tags() -> BTreeSet<String> {
        let schema = serde_json::to_value(schemars::schema_for!(
            crate::glass_slides::SlidesTransaction
        ))
        .unwrap();
        operation_tags(&schema)
    }

    fn operation_tags(schema: &Value) -> BTreeSet<String> {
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
    fn tools_forward_the_sdk_catalog_and_reach_every_core_operation() {
        let Fixture {
            dir: _dir, server, ..
        } = setup();
        let catalog = glassslides_agent::tool_catalog();
        for name in glassslides_agent::TOOL_NAMES {
            let entry = catalog
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap();
            let tool = GlassSlidesTool::new(name, server.clone());
            assert!(
                tool.description()
                    .starts_with(entry["description"].as_str().unwrap()),
                "{name} must forward the SDK description"
            );
            assert_eq!(tool.parameters_schema(), entry["inputSchema"]);
            let writes = matches!(name, "apply_pptx_edits" | "save_pptx");
            assert_eq!(
                tool.category(),
                if writes {
                    ToolCategory::Write
                } else {
                    ToolCategory::Read
                },
                "{name}"
            );
        }
        let apply = GlassSlidesTool::new("apply_pptx_edits", server).parameters_schema();
        let core = core_operation_tags();
        assert!(core.len() >= 23, "the core lists {} operations", core.len());
        assert_eq!(operation_tags(&apply), core);
        assert!(apply.to_string().contains("insert_image_from_asset"));
    }

    #[tokio::test]
    async fn found_slide_text_becomes_anchored_evidence() {
        let Fixture {
            dir: _dir,
            source,
            server,
            ..
        } = setup();
        let opened = call(&server, "open_pptx", json!({"source":source})).await;
        let input = json!({"pptx_id":opened["pptx_id"],"revision":opened["revision"],
            "query":{"kind":"find","text":"revenue increased"}});
        let tool = GlassSlidesTool::new("inspect_pptx", server.clone());
        let result = tool.execute(input.clone()).await;
        let evidence = tool.evidence_from_result(&input, &result);
        assert_eq!(evidence.len(), 1, "{:?}", result.output);
        assert_eq!(evidence[0].anchor_kind.as_deref(), Some("slides"));
        assert_eq!(evidence[0].anchor_label.as_deref(), Some("Slide 1 object"));
        assert_eq!(
            evidence[0].metadata["documentPart"],
            "ppt/slides/slide1.xml"
        );
        assert_eq!(evidence[0].metadata["revision"], opened["revision"]);
        assert!(evidence[0].passage_text.contains("Revenue increased 12%"));
        let hit: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(
            evidence[0].metadata["shapeId"],
            hit["items"][0]["anchor"]["shape_id"]
        );
        // Other tools' results never become evidence.
        let verify = GlassSlidesTool::new("verify_pptx_edits", server);
        assert!(verify.evidence_from_result(&input, &result).is_empty());
    }

    /// The recorded slides tool traces: the locked copy of
    /// glassslides-agent's `tests/fixtures/slides_tool_traces`.
    fn recorded_trace_files() -> Vec<Value> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides_tool_traces");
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

    /// Copy a trace file's fixture decks and picture assets into `dir`
    /// under the names its requests reference.
    fn stage_trace_inputs(dir: &Path, file: &Value) {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides");
        for name in file["sources"].as_array().unwrap() {
            let name = name.as_str().unwrap();
            std::fs::copy(fixtures.join(name), dir.join(name)).unwrap();
        }
        for (name, bytes) in file["assets"].as_object().unwrap() {
            let bytes: Vec<u8> = serde_json::from_value(bytes.clone()).unwrap();
            std::fs::write(dir.join(name), bytes).unwrap();
        }
    }

    /// Keyless replay through this adapter: a server for the recorded run,
    /// fed only the recorded requests, returns every recorded result and
    /// refusal. A save reports its absolute path, which must be the recorded
    /// destination in the run's directory, and the file there must hold the
    /// recorded revision.
    #[tokio::test]
    async fn recorded_tool_traces_replay_exactly_through_the_glasswork_host() {
        let files = recorded_trace_files();
        assert_eq!(files.len(), 9);
        for file in files {
            let family = file["family"].as_str().unwrap();
            let Fixture { dir, server, .. } = setup_for_run(
                PermissionMode::Auto,
                Arc::new(Mutex::new(crate::security::TrustManager::new())),
                file["session_id"].as_str().unwrap().into(),
            );
            stage_trace_inputs(dir.path(), &file);
            for trace in file["traces"].as_array().unwrap() {
                let name = glassslides_agent::TOOL_NAMES
                    .into_iter()
                    .find(|name| trace["tool"] == *name)
                    .unwrap();
                let result = GlassSlidesTool::new(name, server.clone())
                    .execute(trace["request"].clone())
                    .await;
                let actual: Value = if result.success {
                    serde_json::from_str(result.output.as_deref().unwrap()).unwrap()
                } else {
                    json!({"error": serde_json::from_str::<Value>(&result.error.unwrap()).unwrap()})
                };
                let mut expected = trace["result"].clone();
                if let Some(output) = expected.get("output").cloned() {
                    let published = dir.path().join(output["reference"].as_str().unwrap());
                    let bytes = std::fs::read(&published).unwrap();
                    assert_eq!(json!(SlidesRevision::of(&bytes)), output["revision"]);
                    let reported = actual["path"].as_str().unwrap();
                    assert_eq!(
                        Path::new(reported).canonicalize().unwrap(),
                        published.canonicalize().unwrap(),
                        "{family}"
                    );
                    expected["output"]["reference"] = json!(reported);
                    expected["path"] = json!(reported);
                }
                assert_eq!(actual, expected, "{family}: {name} diverged");
            }
        }
    }

    /// pptx_edit and the canonical tools write the same bytes for the same
    /// edit. Every recorded creation, and every recorded apply pptx_edit can
    /// express (it refuses pictures), runs through the live pptx_edit tool
    /// on the same base deck: its output must have the revision (size and
    /// SHA-256) the canonical tools recorded, and its receipt must be the
    /// recorded one less the slide snapshots the canonical result leaves
    /// out. Every typed operation pptx_edit offers is compared; its exact
    /// `replacements` mode has no canonical operation, so nothing here
    /// compares it.
    #[tokio::test]
    async fn pptx_edit_writes_the_bytes_the_canonical_tools_recorded() {
        let mut compared = BTreeSet::new();
        let mut creations = 0;
        for file in recorded_trace_files() {
            let family = file["family"].as_str().unwrap();
            let dir = tempfile::tempdir().unwrap();
            stage_trace_inputs(dir.path(), &file);
            let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
                .path()
                .to_path_buf()])));
            let publications = Arc::new(PublicationRefusalCheck::new(
                Default::default(),
                String::new(),
                Default::default(),
                sandbox.clone(),
            ));
            let pptx_edit = super::super::pptx_tools::PptxEditTool::with_cwd(
                sandbox,
                Some(dir.path().to_string_lossy().into()),
                publications,
            );
            // Each deck pptx_edit wrote, by revision, starting with the sources.
            let mut decks = std::collections::BTreeMap::new();
            for name in file["sources"].as_array().unwrap() {
                let path = dir.path().join(name.as_str().unwrap());
                let revision = SlidesRevision::of(&std::fs::read(&path).unwrap());
                decks.insert(json!(revision).to_string(), path);
            }
            let successes = file["traces"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|trace| trace["result"].get("error").is_none());
            for (step, trace) in successes.enumerate() {
                let (request, recorded) = (&trace["request"], &trace["result"]);
                let output = dir.path().join(format!("pptx-edit-{step}.pptx"));
                let transaction = &request["transaction"];
                let edits = transaction["edits"].as_array();
                let input = match trace["tool"].as_str().unwrap() {
                    "open_pptx" if request.get("create").is_some() => {
                        creations += 1;
                        json!({"outputPath": output, "slides": request["create"]["slides"]})
                    }
                    "apply_pptx_edits"
                        if !edits.unwrap().iter().any(|edit| {
                            matches!(
                                edit["op"].as_str(),
                                Some("insert_image" | "insert_image_from_asset")
                            )
                        }) =>
                    {
                        let base = &decks[&transaction["base_revision"].to_string()];
                        json!({"path": base, "outputPath": output,
                               "baseRevision": transaction["base_revision"],
                               "edits": transaction["edits"]})
                    }
                    _ => continue,
                };
                let result = pptx_edit.execute(input).await;
                assert!(result.success, "{family}: {:?}", result.error);
                let revision = json!(SlidesRevision::of(&std::fs::read(&output).unwrap()));
                assert_eq!(revision, recorded["revision"], "{family}: bytes differ");
                if let Some(edits) = edits {
                    let written: Value =
                        serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
                    let mut receipt = written["receipt"].clone();
                    let receipt = receipt.as_object_mut().unwrap();
                    receipt.remove("before");
                    receipt.remove("after");
                    let mut expected = recorded["receipt"].clone();
                    expected.as_object_mut().unwrap().remove("changed_slides");
                    assert_eq!(
                        Value::from(receipt.clone()),
                        expected,
                        "{family}: receipts differ"
                    );
                    compared.extend(
                        edits
                            .iter()
                            .map(|edit| edit["op"].as_str().unwrap().to_owned()),
                    );
                }
                decks.insert(revision.to_string(), output);
            }
        }
        assert!(creations >= 1);
        let mut offered = core_operation_tags();
        offered.remove("insert_image");
        assert_eq!(compared, offered);
    }
}
