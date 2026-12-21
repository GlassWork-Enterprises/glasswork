//! GlassWork policy adapter for the canonical GlassDocx tools.
//! One server belongs to one run. The SDK owns retained semantics; this
//! adapter owns filesystem scope, publication, clocks and durable audit.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use glassdocx_agent::{
    DocxOutputRef, DocxToolAction, DocxToolHost, DocxToolIntent, DocxToolLimits, DocxToolServer,
    DocxToolTrace, MAX_REFERENCE_BYTES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::evidence::EvidenceRecord;
use super::office_support::OfficeToolContext;
use super::tool_gate::{AdmittedCall, PublicationRefusalCheck};
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::glass_docx::{DocxDocument, DocxRevision};
use crate::security::sandbox::{FileOperation, FileSandbox};
use crate::storage::artifact_versions::{
    next_available_versioned_path, publish_artifact_with_validation, refuse_source_overwrite,
    ArtifactPublication,
};

pub type SharedDocxServer = Arc<Mutex<DocxToolServer<GlassWorkDocxHost>>>;

pub struct GlassWorkDocxHost {
    context: OfficeToolContext,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
    /// The call `GlassDocxTool::execute` is running, as the gate judged it.
    /// Set only around the server call; a publication without one is refused.
    admitted: Option<AdmittedCall>,
}

pub(crate) fn server(
    sandbox: Arc<Mutex<FileSandbox>>,
    cwd: Option<String>,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
) -> SharedDocxServer {
    Arc::new(Mutex::new(DocxToolServer::with_session_id(
        GlassWorkDocxHost {
            context: OfficeToolContext::new(sandbox, cwd),
            session_id,
            run_id: run_id.clone(),
            publications,
            admitted: None,
        },
        DocxToolLimits::default(),
        run_id,
    )))
}

impl GlassWorkDocxHost {
    fn destination(&self, intent: &DocxToolIntent) -> Result<PathBuf, String> {
        match (&intent.destination, &intent.source) {
            (Some(destination), _) => Ok(self.context.resolve(destination)),
            (None, Some(source)) => {
                Ok(next_available_versioned_path(&self.context.resolve(source)))
            }
            (None, None) => {
                Err("save_docx requires destination for a newly created document".into())
            }
        }
    }
    fn read_source(&self, reference: &str) -> Result<Vec<u8>, String> {
        let path = self.context.resolve(reference);
        self.context.check(&path, FileOperation::Read)?;
        match path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("docx" | "docm") => {}
            Some("doc" | "rtf") => return Err(super::office_support::LEGACY_DOC_HINT.into()),
            _ => return Err("open_docx supports .docx and .docm sources".into()),
        }
        // Read one extra byte to enforce the core's source limit before retaining
        // an untrusted file, including a file that grows after metadata is read.
        let source_limit = crate::glass_docx::MAX_SOURCE_BYTES as u64;
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .map_err(|e| {
                format!(
                    "Could not open {}: {}",
                    path.display(),
                    crate::utils::describe_read_error(&e)
                )
            })?
            .take(source_limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > source_limit {
            return Err(format!("DOCX source exceeds {source_limit} bytes"));
        }
        Ok(bytes)
    }
    fn asset_path(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self.context.resolve(reference);
        self.context.check(&path, FileOperation::Read)?;
        if !matches!(
            path.extension()
                .and_then(|v| v.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("png" | "jpg" | "jpeg")
        ) {
            return Err("Image assets must use .png, .jpg or .jpeg".into());
        }
        Ok(path)
    }
}

impl DocxToolHost for GlassWorkDocxHost {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String> {
        if let Some(source) = &intent.source {
            self.context
                .check(&self.context.resolve(source), FileOperation::Read)?;
        }
        for reference in &intent.asset_sources {
            self.asset_path(reference)?;
        }
        if intent.action == DocxToolAction::Save {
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
        let path = self.asset_path(reference)?;
        let metadata = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() > max_bytes as u64 {
            return Err(format!(
                "Image asset must be a regular file no larger than {max_bytes} bytes"
            ));
        }
        let file = std::fs::File::open(&path).map_err(|e| {
            format!(
                "Could not open image {}: {}",
                path.display(),
                crate::utils::describe_read_error(&e)
            )
        })?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() > max_bytes as u64 {
            return Err(format!(
                "Image asset must be a regular file no larger than {max_bytes} bytes"
            ));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > max_bytes {
            return Err("Image asset grew beyond its byte allowance".into());
        }
        Ok(bytes)
    }
    fn write_output(
        &mut self,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<DocxOutputRef, String> {
        self.authorize(intent)?;
        if let (Some(source), Some(revision)) = (&intent.source, &intent.source_revision) {
            if &DocxRevision::of(&self.read_source(source)?) != revision {
                return Err(
                    "The source file changed outside this run; open it again before saving".into(),
                );
            }
        }
        let document = DocxDocument::open(bytes.to_vec())?;
        let destination = self.destination(intent)?;
        if !matches!(
            destination
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("docx" | "docm")
        ) {
            return Err("save_docx destination must end in .docx or .docm".into());
        }
        let required_extension = match document.descriptor().format {
            crate::glass_docx::DocxFormat::Docx => "docx",
            crate::glass_docx::DocxFormat::Docm => "docm",
        };
        if !destination
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case(required_extension))
        {
            return Err(format!(
                "The retained package format requires the .{required_extension} extension"
            ));
        }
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
                        "The output path exceeds the GlassDocx {MAX_REFERENCE_BYTES}-byte reference limit"
                    ));
                }
                Ok(())
            },
        )?;
        Ok(DocxOutputRef {
            reference: published.to_string_lossy().into_owned(),
            revision: document.revision().clone(),
        })
    }
    fn retain_draft(
        &mut self,
        id: &str,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<bool, String> {
        let Some(run) =
            crate::conversation::store::get_run(&self.run_id).map_err(|e| e.to_string())?
        else {
            // Legacy/standalone callers have no durable conversation owner.
            return Ok(false);
        };
        let root = crate::storage::db::app_data_dir().ok_or("Draft storage is unavailable")?;
        let source = intent
            .source
            .as_deref()
            .map(|source| self.context.resolve(source));
        super::document_drafts::retain(
            &root,
            &run.thread_id,
            &self.run_id,
            id,
            source.as_deref().and_then(Path::to_str),
            bytes,
        )?;
        Ok(true)
    }
    fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String> {
        if trace.tool == "save_docx" && trace.result["completion_state"] == "saved" {
            if let (Some(id), Some(hash)) = (
                trace.request["docx_id"].as_str(),
                trace.result["revision"]["content_hash"].as_str(),
            ) {
                super::document_drafts::mark_published(&self.run_id, id, hash)?;
            }
        }
        let details = serde_json::to_string(&json!({ "run_id": self.run_id, "trace": trace }))
            .map_err(|e| e.to_string())?;
        crate::storage::trust_store::save_audit_entry(
            &self.session_id,
            &trace.tool,
            "GlassDocx canonical tool",
            if trace.result.get("error").is_some() {
                "Failed"
            } else {
                "Completed"
            },
            Some(&details),
        )
        .map_err(|e| format!("Could not persist GlassDocx trace: {e}"))
    }
}

/// GlassWork's destination policy, which the SDK leaves to its host.
const SAVE_POLICY: &str = " GlassWork defaults to the next sibling version of the source, \
    requires a destination for a created document, and never overwrites an existing file or the source.";

/// The SDK owns each tool's description and schema; this adapter forwards them.
fn catalog_entry(name: &str) -> Value {
    glassdocx_agent::tool_catalog()
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == name).cloned())
        .expect("registered canonical GlassDocx tool")
}

pub struct GlassDocxTool {
    name: &'static str,
    description: String,
    server: SharedDocxServer,
}
impl GlassDocxTool {
    pub fn new(name: &'static str, server: SharedDocxServer) -> Self {
        let mut description = catalog_entry(name)["description"]
            .as_str()
            .expect("canonical GlassDocx description")
            .to_string();
        if name == "save_docx" {
            description.push_str(SAVE_POLICY);
        }
        Self {
            name,
            description,
            server,
        }
    }
    fn source_intent(&self, input: &Value) -> Option<DocxToolIntent> {
        self.server.lock().intent_for(self.name, input).ok()
    }
}

#[async_trait]
impl Tool for GlassDocxTool {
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
        if matches!(self.name, "apply_docx_edits" | "save_docx") {
            ToolCategory::Write
        } else {
            ToolCategory::Read
        }
    }
    fn side_effects(&self) -> &str {
        if self.name == "save_docx" {
            "Publishes a new versioned DOCX and records its audit trace."
        } else if self.name == "open_docx" {
            "Opens run-scoped handles. New document content is retained as a private recovery copy before acknowledgment in conversation runs; no final version is published."
        } else if self.name == "apply_docx_edits" {
            "Retains a private recovery copy before acknowledging edits in a conversation run; does not publish a final version. Records its audit trace."
        } else {
            "Retains run-scoped document state and records its audit trace."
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
            if self.name == "save_docx" {
                if let Ok(destination) = self.server.lock().host().destination(&core) {
                    intent = intent.touching(destination.to_string_lossy(), FileOperation::Write);
                }
            }
        }
        intent
    }
    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "invalid GlassDocx request", markers: &["\"code\":\"invalid_request\""],
            recovery_hint: "Open with open_docx, then copy its docx_id/revision into the generated inspect/apply/verify/save schemas; do not guess stale anchors or fields.",
            preserve_original: true,
        })
    }
    async fn execute(&self, mut input: Value) -> ToolResult {
        if let Some(error) = super::office_support::misplaced_inspect_request(self.name, &input) {
            return ToolResult::error(error);
        }
        // Captured before host attribution below: the input the gate judged.
        let admitted = AdmittedCall::of(self, &input);
        // Canonical wire shapes are retained unchanged except for host-owned
        // default attribution. Author identity supplied explicitly remains intact.
        if self.name == "apply_docx_edits" {
            if let Some(transaction) = input.get_mut("transaction").and_then(Value::as_object_mut) {
                if transaction.get("author").is_none_or(Value::is_null) {
                    transaction.insert("author".into(), json!("GlassWork"));
                }
                if transaction.get("date").is_none_or(Value::is_null) {
                    transaction.insert("date".into(), json!(chrono::Utc::now().to_rfc3339()));
                }
            }
        }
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
                ToolResult::ok(value)
            }
            Ok(Err(error)) => ToolResult::error(
                serde_json::to_string(&error).unwrap_or_else(|_| error.message.clone()),
            ),
            Err(error) => ToolResult::error(format!("GlassDocx worker failed: {error}")),
        }
    }
    fn evidence_from_result(&self, input: &Value, result: &ToolResult) -> Vec<EvidenceRecord> {
        if self.name != "inspect_docx" || !result.success {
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
        items.iter().filter_map(|item| {
            let text = item["text"].as_str()?;
            let anchor = item.get("anchor")?;
            let mut evidence = EvidenceRecord::captured("document", Path::new(&source).file_name()?.to_string_lossy(), &source, text, None,
                json!({"path":source,"documentType":"docx","revision":body["revision"],"documentPart":anchor["part"],"paragraphId":anchor["paragraph_id"]}))?;
            evidence.anchor_kind = Some("docx".into()); evidence.anchor_label = Some("Document paragraph".into()); Some(evidence)
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::test_trust::add_test_resource_policy;
    use crate::glass_docx::{DocxCreateSpec, DocxNewParagraph};
    fn setup() -> (tempfile::TempDir, PathBuf, SharedDocxServer) {
        setup_with_policy(
            super::super::types::PermissionMode::Auto,
            Arc::new(Mutex::new(crate::security::TrustManager::new())),
        )
    }
    fn setup_with_policy(
        mode: super::super::types::PermissionMode,
        trust: Arc<Mutex<crate::security::TrustManager>>,
    ) -> (tempfile::TempDir, PathBuf, SharedDocxServer) {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memo.docx");
        let document = DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![DocxNewParagraph {
                text: "Original paragraph".into(),
                style: None,
            }],
            ..Default::default()
        })
        .unwrap();
        std::fs::write(&path, document.source_bytes()).unwrap();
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
            session_id,
            uuid::Uuid::new_v4().to_string(),
            publications,
        );
        (dir, path, server)
    }
    async fn call(server: &SharedDocxServer, name: &'static str, input: Value) -> Value {
        let result = GlassDocxTool::new(name, server.clone())
            .execute(input)
            .await;
        assert!(result.success, "{:?}", result.error);
        let value: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert!(value.get("audit_error").is_none(), "{value}");
        value
    }
    #[tokio::test]
    async fn misplaced_inspect_request_names_generic_tool_without_reading_or_masking_validation() {
        let (_dir, _source, server) = setup();
        let tool = GlassDocxTool::new("inspect_docx", server.clone());
        let result = tool
            .execute(json!({"target":"/missing/file.docx", "request":{"type":"verify"}}))
            .await;
        assert!(!result.success);
        assert!(result.output.is_none());
        let error: Value = serde_json::from_str(&result.error.unwrap()).unwrap();
        assert_eq!(error["code"], "invalid_request");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("tool named `inspect`"), "{message}");
        assert!(
            message.contains(
                r#"{"target":"/absolute/path/to/file.docx","request":{"type":"verify"}}"#
            ),
            "{message}"
        );
        let canonical =
            json!({"docx_id":"missing", "revision":"missing", "query":{"kind":"structure"}});
        let expected = serde_json::to_string(
            &server
                .lock()
                .call("inspect_docx", canonical.clone())
                .unwrap_err(),
        )
        .unwrap();
        assert_eq!(
            tool.execute(canonical).await.error.as_deref(),
            Some(expected.as_str())
        );
    }
    #[tokio::test]
    async fn canonical_tools_share_one_revision_bound_session_and_publish_verified_bytes() {
        let (_dir, source, server) = setup();
        let original = std::fs::read(&source).unwrap();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let inspected = call(&server, "inspect_docx", json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"}})).await;
        let edited = call(&server, "apply_docx_edits", json!({"docx_id":opened["docx_id"],"transaction":{
            "base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":inspected["items"][0]["anchor"],"text":"Verified revision"}]
        }})).await;
        assert_ne!(edited["revision"], opened["revision"]);
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let verified = call(
            &server,
            "verify_docx_edits",
            json!({"docx_id":opened["docx_id"],"revision":edited["revision"]}),
        )
        .await;
        assert_eq!(verified["semantic_verified"], true);
        assert_eq!(verified["rendered_pages_verified"], false);
        let intent = GlassDocxTool::new("save_docx", server.clone())
            .intent(&json!({"docx_id":opened["docx_id"],"revision":edited["revision"]}));
        assert!(intent
            .paths
            .iter()
            .any(|path| path.operation == FileOperation::Write
                && path.path.ends_with("memo_v02.docx")));
        let saved = call(
            &server,
            "save_docx",
            json!({"docx_id":opened["docx_id"],"revision":edited["revision"]}),
        )
        .await;
        let output = saved["path"].as_str().unwrap();
        assert!(output.ends_with("memo_v02.docx"));
        let written = DocxDocument::open(std::fs::read(output).unwrap()).unwrap();
        assert_eq!(written.descriptor().paragraphs[0].text, "Verified revision");
        assert_eq!(std::fs::read(&source).unwrap(), original);
        assert_eq!(
            serde_json::to_value(written.revision()).unwrap(),
            saved["revision"]
        );
    }
    fn peer_server(directory: &Path) -> SharedDocxServer {
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
            directory.to_path_buf()
        ])));
        let session = uuid::Uuid::new_v4().to_string();
        let publications = Arc::new(PublicationRefusalCheck::new(
            super::super::config::AgentConfig {
                permission_mode: Some(super::super::types::PermissionMode::Auto),
                working_directory: Some(directory.to_string_lossy().into()),
                ..Default::default()
            },
            session.clone(),
            Arc::new(Mutex::new(crate::security::TrustManager::new())),
            sandbox.clone(),
        ));
        server(
            sandbox,
            Some(directory.to_string_lossy().into()),
            session,
            uuid::Uuid::new_v4().to_string(),
            publications,
        )
    }

    #[tokio::test]
    async fn parallel_runs_keep_document_handles_and_publications_owned() {
        let (directory, source, a) = setup();
        let original = DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![
                DocxNewParagraph {
                    text: "First original paragraph".into(),
                    style: None,
                },
                DocxNewParagraph {
                    text: "Second original paragraph".into(),
                    style: None,
                },
            ],
            ..Default::default()
        })
        .unwrap();
        std::fs::write(&source, original.source_bytes()).unwrap();
        let b = peer_server(directory.path());
        let opened_a = call(&a, "open_docx", json!({"source":source})).await;
        let opened_b = call(&b, "open_docx", json!({"source":source})).await;
        assert_ne!(opened_a["docx_id"], opened_b["docx_id"]);
        let foreign=GlassDocxTool::new("inspect_docx",b.clone()).execute(json!({"docx_id":opened_a["docx_id"],"revision":opened_a["revision"],"query":{"kind":"structure"}})).await;
        assert!(
            !foreign.success,
            "a run must not resolve another run's handle"
        );
        let mut edits = Vec::new();
        for (server, opened, index, text) in [
            (&a, &opened_a, 0, "Agent A changed first"),
            (&b, &opened_b, 1, "Agent B changed second"),
        ] {
            let paragraphs=call(server,"inspect_docx",json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"}})).await;
            let edited=call(server,"apply_docx_edits",json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":paragraphs["items"][index]["anchor"],"text":text}]}})).await;
            edits.push(json!({"docx_id":opened["docx_id"],"revision":edited["revision"]}));
        }
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let saved = std::thread::scope(|scope| {
            let jobs = [a, b]
                .into_iter()
                .zip(edits)
                .map(|(server, request)| {
                    let barrier = barrier.clone();
                    scope.spawn(move || {
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .unwrap();
                        barrier.wait();
                        runtime.block_on(call(&server, "save_docx", request))
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_ne!(
            saved[0]["path"], saved[1]["path"],
            "racing default names must never clobber a sibling"
        );
        assert_eq!(std::fs::read(&source).unwrap(), original.source_bytes());
        for (result, expected) in saved.iter().zip([
            ["Agent A changed first", "Second original paragraph"],
            ["First original paragraph", "Agent B changed second"],
        ]) {
            let reopened =
                DocxDocument::open(std::fs::read(result["path"].as_str().unwrap()).unwrap())
                    .unwrap();
            assert_eq!(
                reopened
                    .descriptor()
                    .paragraphs
                    .iter()
                    .map(|p| p.text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
        if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
            println!("DOCX_OWNERSHIP_EVIDENCE {}", directory.path().display());
            let _ = directory.keep();
        }
    }

    #[tokio::test]
    async fn an_external_edit_keeps_its_bytes_when_a_stale_run_publishes() {
        let (directory, source, agent) = setup();
        let original = std::fs::read(&source).unwrap();
        let opened = call(&agent, "open_docx", json!({"source":source})).await;
        let paragraph=call(&agent,"inspect_docx",json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"paragraphs"}})).await;
        let edited=call(&agent,"apply_docx_edits",json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[{"op":"set_paragraph_text","anchor":paragraph["items"][0]["anchor"],"text":"Agent retained draft"}]}})).await;
        let human = DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![DocxNewParagraph {
                text: "Human's newer content".into(),
                style: None,
            }],
            ..Default::default()
        })
        .unwrap();
        std::fs::write(&source, human.source_bytes()).unwrap();
        let refused = GlassDocxTool::new("save_docx", agent.clone())
            .execute(json!({"docx_id":opened["docx_id"],"revision":edited["revision"]}))
            .await;
        assert!(!refused.success);
        assert!(refused.error.unwrap().contains("changed outside"));
        assert_eq!(std::fs::read(&source).unwrap(), human.source_bytes());
        assert!(!directory.path().join("memo_v02.docx").exists());
        let retained=call(&agent,"inspect_docx",json!({"docx_id":opened["docx_id"],"revision":edited["revision"],"query":{"kind":"paragraphs"}})).await;
        assert_eq!(retained["items"][0]["text"], "Agent retained draft");
        assert_ne!(original, human.source_bytes());
    }

    #[tokio::test]
    async fn stale_source_and_source_alias_refuse_before_publication() {
        let (dir, source, server) = setup();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let save = GlassDocxTool::new("save_docx", server.clone());
        let result = save.execute(json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":source})).await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("overwrite"));
        let wrong_format = dir.path().join("wrong.docm");
        let result = save.execute(json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":wrong_format})).await;
        assert!(!result.success);
        assert!(result
            .error
            .unwrap()
            .contains("requires the .docx extension"));
        assert!(!wrong_format.exists());
        std::fs::write(&source, b"External update").unwrap();
        let result = save
            .execute(json!({"docx_id":opened["docx_id"],"revision":opened["revision"]}))
            .await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("changed outside"));
        assert!(!dir.path().join("memo_v02.docx").exists());
    }
    #[tokio::test]
    async fn open_docx_teaches_conversion_for_a_legacy_doc() {
        let (dir, _source, server) = setup();
        let legacy = dir.path().join("old.doc");
        std::fs::write(&legacy, b"legacy binary").unwrap();
        let result = GlassDocxTool::new("open_docx", server.clone())
            .execute(json!({"source": legacy}))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap();
        assert!(error.contains("save it as .docx"), "{error}");
    }
    /// Workbench opens .rtf as a Word session, and GlassDocx cannot read it
    /// either: the refusal teaches the same conversion as a legacy .doc.
    #[tokio::test]
    async fn open_docx_teaches_conversion_for_an_rtf() {
        let (dir, _source, server) = setup();
        let rtf = dir.path().join("letter.rtf");
        std::fs::write(&rtf, b"{\\rtf1 Hello}").unwrap();
        let result = GlassDocxTool::new("open_docx", server.clone())
            .execute(json!({"source": rtf}))
            .await;
        assert!(!result.success);
        let error = result.error.unwrap();
        assert!(error.contains("save it as .docx"), "{error}");
        assert!(error.contains(".rtf"), "{error}");
    }
    /// save_docx publishes a new `_vNN` file, which takes its source's
    /// mode: a version of a private document is private too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_saved_version_of_a_private_document_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, source, server) = setup();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600)).unwrap();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let saved = call(
            &server,
            "save_docx",
            json!({"docx_id":opened["docx_id"],"revision":opened["revision"]}),
        )
        .await;
        let output = PathBuf::from(saved["path"].as_str().unwrap());
        assert!(output.ends_with("memo_v02.docx"), "{}", output.display());
        let mode = std::fs::metadata(&output).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{mode:o}");
    }
    /// A read-only original is the "protect it, save a _vNN" workflow: the
    /// version saves and stays owner-writable instead of failing EACCES.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_saved_version_of_a_read_only_document_is_owner_writable() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, source, server) = setup();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o444)).unwrap();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let saved = call(
            &server,
            "save_docx",
            json!({"docx_id":opened["docx_id"],"revision":opened["revision"]}),
        )
        .await;
        let output = PathBuf::from(saved["path"].as_str().unwrap_or_else(|| panic!("{saved}")));
        assert!(output.ends_with("memo_v02.docx"), "{}", output.display());
        let mode = std::fs::metadata(&output).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "{mode:o}");
    }
    #[tokio::test]
    async fn save_refuses_actual_denied_candidate_after_prior_name_is_taken() {
        use super::super::tool_gate::{ToolGate, ToolGateDecision};
        use super::super::types::PermissionMode;
        use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};

        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        let (dir, source, server) = setup_with_policy(PermissionMode::Auto, trust.clone());
        let original = std::fs::read(&source).unwrap();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let occupied = dir.path().join("memo_v02.docx");
        let denied = dir.path().join("memo_v03.docx");
        add_test_resource_policy(
            &trust,
            ResourcePolicyKind::Path,
            ResourcePolicyEffect::Deny,
            denied.to_string_lossy(),
        );
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig {
                permission_mode: Some(PermissionMode::Auto),
                ..Default::default()
            },
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        );
        let save = GlassDocxTool::new("save_docx", server.clone());
        let input = json!({"docx_id":opened["docx_id"],"revision":opened["revision"]});
        let intent = save.intent(&input);
        assert!(intent
            .paths
            .iter()
            .any(|target| target.path == occupied.to_string_lossy()));
        assert!(matches!(
            gate.decision(&save, &input, &intent),
            ToolGateDecision::Allowed
        ));
        // Another writer takes the predicted filename after the original call
        // passed the gate. The publication candidate now has a different policy.
        std::fs::write(&occupied, b"Other writer's version").unwrap();
        assert!(matches!(
            gate.decision(&save, &input, &save.intent(&input)),
            ToolGateDecision::Denied(_)
        ));
        let result = save.execute(input).await;
        assert!(
            !result.success,
            "The actual denied candidate was published: {:?}",
            result.output
        );
        assert!(!denied.exists());
        assert_eq!(std::fs::read(&occupied).unwrap(), b"Other writer's version");
        assert_eq!(std::fs::read(source).unwrap(), original);

        // Explicit destination takes the same denial path after persist_noclobber
        // hits a collision inside the allocator, not only during default naming.
        let explicit = json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":occupied});
        assert!(matches!(
            gate.decision(&save, &explicit, &save.intent(&explicit)),
            ToolGateDecision::Allowed
        ));
        assert!(!save.execute(explicit).await.success);
        assert!(!denied.exists());
    }
    /// DontAsk turns every approval into a denial at the gate, so the
    /// candidate re-check must too: a fallback name outside the allow list
    /// is refused, not published as though someone had been asked.
    #[tokio::test]
    async fn dont_ask_save_refuses_a_candidate_outside_the_allow_list() {
        use super::super::tool_gate::{ToolGate, ToolGateDecision};
        use super::super::types::PermissionMode;
        use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};

        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        let (dir, source, server) = setup_with_policy(PermissionMode::DontAsk, trust.clone());
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let occupied = dir.path().join("memo_v02.docx");
        let unlisted = dir.path().join("memo_v03.docx");
        for allowed in [&source, &occupied] {
            add_test_resource_policy(
                &trust,
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Allow,
                allowed.to_string_lossy(),
            );
        }
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig {
                permission_mode: Some(PermissionMode::DontAsk),
                ..Default::default()
            },
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        );
        let save = GlassDocxTool::new("save_docx", server.clone());
        let input = json!({"docx_id":opened["docx_id"],"revision":opened["revision"]});
        assert!(matches!(
            gate.decision(&save, &input, &save.intent(&input)),
            ToolGateDecision::Allowed
        ));
        std::fs::write(&occupied, b"Other writer's version").unwrap();
        let result = save.execute(input).await;
        assert!(
            !result.success,
            "dont_ask published an unlisted candidate: {:?}",
            result.output
        );
        assert!(!unlisted.exists());
    }
    #[tokio::test]
    async fn approved_always_ask_save_keeps_its_allowed_destination() {
        use super::super::tool_gate::{ToolGate, ToolGateDecision};
        use super::super::types::PermissionMode;
        use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};
        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        let (dir, source, server) = setup_with_policy(PermissionMode::Default, trust.clone());
        trust
            .lock()
            .set_policy(
                "save_docx".into(),
                crate::security::trust::TrustPolicy::AlwaysAsk,
            )
            .unwrap();
        add_test_resource_policy(
            &trust,
            ResourcePolicyKind::Path,
            ResourcePolicyEffect::Allow,
            dir.path().to_string_lossy(),
        );
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let save = GlassDocxTool::new("save_docx", server.clone());
        let input = json!({"docx_id":opened["docx_id"],"revision":opened["revision"],
            "destination":dir.path().join("approved.docx")});
        let gate = ToolGate::for_test(
            Default::default(),
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust.clone()),
            None,
        );
        // The upstream caller asks once. execute below represents that approved
        // call; candidate refusal checks must not ask AlwaysAsk a second time.
        assert!(matches!(
            gate.decision(&save, &input, &save.intent(&input)),
            ToolGateDecision::NeedsApproval(_)
        ));
        let audited = trust.lock().get_audit_log().len();
        let result = save.execute(input).await;
        assert!(result.success, "{:?}", result.error);
        assert!(dir.path().join("approved.docx").exists());
        // The gate's row is the decision the user answered. A candidate
        // re-check must not append a second "NeedsApproval" row after it.
        assert_eq!(trust.lock().get_audit_log().len(), audited);
    }
    #[tokio::test]
    async fn retained_sources_reach_the_normal_policy_gate_and_schemas_come_from_sdk() {
        let (_dir, source, server) = setup();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        for name in ["inspect_docx", "apply_docx_edits", "verify_docx_edits"] {
            let request = match name {
                "apply_docx_edits" => {
                    json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":opened["revision"],"edits":[]}})
                }
                "inspect_docx" => {
                    json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"query":{"kind":"structure"}})
                }
                _ => json!({"docx_id":opened["docx_id"],"revision":opened["revision"]}),
            };
            let tool = GlassDocxTool::new(name, server.clone());
            assert!(tool
                .intent(&request)
                .paths
                .iter()
                .any(|path| path.path == source.to_string_lossy()
                    && path.operation == FileOperation::Read));
            assert!(tool.parameters_schema().get("properties").is_some());
        }
        let tool = GlassDocxTool::new("inspect_docx", server);
        assert!(!tool.execute(json!({"docx_id":"wrong","revision":opened["revision"],"query":{"kind":"structure"}})).await.success);
    }
    #[test]
    fn descriptions_and_schemas_are_the_sdk_catalog_entries() {
        let (_dir, _source, server) = setup();
        for entry in glassdocx_agent::tool_catalog().as_array().unwrap() {
            let name = glassdocx_agent::TOOL_NAMES
                .into_iter()
                .find(|name| entry["name"] == *name)
                .unwrap();
            let tool = GlassDocxTool::new(name, server.clone());
            let sdk = entry["description"].as_str().unwrap();
            assert!(
                tool.description().starts_with(sdk),
                "{name} must forward the SDK description"
            );
            assert_eq!(tool.parameters_schema(), entry["inputSchema"]);
        }
    }
    #[tokio::test]
    async fn image_placements_expose_edit_units_through_the_normal_read_policy() {
        let (dir, _, server) = setup();
        let image = dir.path().join("chart.png");
        std::fs::write(&image, include_bytes!("../../icons/64x64.png")).unwrap();
        let created = call(
            &server,
            "open_docx",
            json!({
                "create":{"paragraphs":[{"text":"Chart heading"}]},
                "create_assets":[{"placement":{"kind":"body","after_paragraph":0},
                    "source_ref":image,"format":"png","width_twips":9360,
                    "height_twips":4320,"alt_text":"Observed chart"}]
            }),
        )
        .await;
        let saved = call(
            &server,
            "save_docx",
            json!({
                "docx_id":created["docx_id"],"revision":created["revision"],
                "destination":dir.path().join("chart.docx")
            }),
        )
        .await;
        let opened = call(&server, "open_docx", json!({"source":saved["path"]})).await;
        let request = json!({"docx_id":opened["docx_id"],"revision":opened["revision"],
            "query":{"kind":"image_placements"},"limit":1});
        let tool = GlassDocxTool::new("inspect_docx", server.clone());
        assert_eq!(tool.category(), ToolCategory::Read);
        assert!(tool.intent(&request).paths.iter().any(|path| {
            path.path == saved["path"].as_str().unwrap() && path.operation == FileOperation::Read
        }));
        assert!(tool
            .parameters_schema()
            .to_string()
            .contains("image_placements"));
        let inspected = call(&server, "inspect_docx", request).await;
        assert_eq!(inspected["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            inspected["items"][0]["geometry"]["edit_size_twips"]["width_twips"],
            9360
        );
        assert_eq!(
            inspected["items"][0]["geometry"]["edit_size_twips"]["height_twips"],
            4320
        );
        assert_eq!(inspected["complete"], true);
    }
    #[tokio::test]
    async fn creation_asset_paths_reach_policy_and_saved_package_retains_bounded_images() {
        let (dir, _, server) = setup();
        let logo = dir.path().join("logo.png");
        std::fs::write(&logo, include_bytes!("../../icons/64x64.png")).unwrap();
        let input = json!({"create":{"paragraphs":[{"text":"Investor letter"}]},"create_assets":[{"placement":{"kind":"first_page_header"},"source_ref":logo,"format":"png","width_twips":720,"height_twips":720,"alt_text":"Fund logo"}]});
        let tool = GlassDocxTool::new("open_docx", server.clone());
        let intent = tool.intent(&input);
        assert_eq!(intent.paths.len(), 1);
        assert_eq!(intent.paths[0].path, logo.to_string_lossy());
        assert_eq!(intent.paths[0].operation, FileOperation::Read);
        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        add_test_resource_policy(
            &trust,
            crate::security::trust::ResourcePolicyKind::Path,
            crate::security::trust::ResourcePolicyEffect::Deny,
            logo.to_string_lossy(),
        );
        let gate = super::super::tool_gate::ToolGate::for_test(
            super::super::config::AgentConfig::default(),
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        );
        let mut forged = input.clone();
        forged["_host_paths"] = json!(["allowed.png"]);
        assert!(
            matches!(
                gate.decision(&tool, &forged, &intent),
                super::super::tool_gate::ToolGateDecision::Denied(_)
            ),
            "Image intent must reach resource policy despite forged raw metadata"
        );
        let opened = call(&server, "open_docx", input).await;
        assert_eq!(
            opened["creation_assets"][0]["source_ref"],
            logo.to_string_lossy().as_ref()
        );
        let destination = dir.path().join("letter.docx");
        call(&server,"save_docx",json!({"docx_id":opened["docx_id"],"revision":opened["revision"],"destination":destination})).await;
        let reopened = DocxDocument::open(std::fs::read(destination).unwrap()).unwrap();
        assert_eq!(reopened.descriptor().images.len(), 1);
        let mut locked = server.lock();
        assert!(locked
            .host_mut()
            .resolve_asset(logo.to_str().unwrap(), 8)
            .unwrap_err()
            .contains("no larger"));
        let oversized = dir.path().join("oversized.png");
        std::fs::File::create(&oversized)
            .unwrap()
            .set_len(crate::glass_docx::MAX_CREATE_IMAGE_BYTES as u64 + 1)
            .unwrap();
        assert!(locked
            .host_mut()
            .resolve_asset(
                oversized.to_str().unwrap(),
                crate::glass_docx::MAX_CREATE_IMAGE_BYTES
            )
            .is_err());
        assert!(locked
            .host_mut()
            .resolve_asset(dir.path().join(".ssh/key.png").to_str().unwrap(), 1024)
            .is_err());
        assert!(locked
            .host_mut()
            .resolve_asset(dir.path().join("memo.docx").to_str().unwrap(), 1024)
            .unwrap_err()
            .contains(".png"));
    }
    #[tokio::test]
    async fn retained_image_asset_paths_reach_policy_and_save_without_changing_sources() {
        let (dir, source, server) = setup();
        let original = std::fs::read(&source).unwrap();
        let chart = dir.path().join("chart.png");
        let image_bytes = include_bytes!("../../icons/64x64.png");
        std::fs::write(&chart, image_bytes).unwrap();
        let opened = call(&server, "open_docx", json!({"source":source})).await;
        let image_edit = json!({"op":"insert_image_from_asset","source_ref":chart,"format":"png",
            "width_twips":1440,"height_twips":720,"alt_text":"Financial chart"});
        let input = json!({"docx_id":opened["docx_id"],"transaction":{
            "base_revision":opened["revision"],"edits":[image_edit]}});
        let tool = GlassDocxTool::new("apply_docx_edits", server.clone());
        let intent = tool.intent(&input);
        assert!(intent
            .paths
            .iter()
            .any(|p| p.path == chart.to_string_lossy() && p.operation == FileOperation::Read));
        let trust = Arc::new(Mutex::new(crate::security::TrustManager::new()));
        add_test_resource_policy(
            &trust,
            crate::security::trust::ResourcePolicyKind::Path,
            crate::security::trust::ResourcePolicyEffect::Deny,
            chart.to_string_lossy(),
        );
        let gate = super::super::tool_gate::ToolGate::for_test(
            super::super::config::AgentConfig::default(),
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        );
        assert!(matches!(
            gate.decision(&tool, &input, &intent),
            super::super::tool_gate::ToolGateDecision::Denied(_)
        ));
        // Ordinary outside-workspace reads are allowed by the existing policy.
        // A synthetic path below the home .ssh blocklist must fail before any
        // filesystem read; no real secret fixture is created or inspected.
        let denied_path = dirs::home_dir().unwrap().join(".ssh").join(format!(
            "glasswork-denied-image-fixture-{}.png",
            uuid::Uuid::new_v4()
        ));
        let mut denied = input.clone();
        denied["transaction"]["edits"][0]["source_ref"] = json!(denied_path);
        let denied_result = tool.execute(denied).await;
        assert!(!denied_result.success);
        assert!(denied_result.error.unwrap().contains("Access denied"));
        // The same source revision still works: the denied read did not apply an edit.
        let edited = call(&server, "apply_docx_edits", input).await;
        assert_eq!(
            edited["edit_assets"][0]["source_ref"],
            chart.to_string_lossy().as_ref()
        );
        assert_eq!(edited["edit_assets"][0]["byte_count"], image_bytes.len());
        let destination = dir.path().join("updated.docx");
        call(&server, "save_docx", json!({"docx_id":opened["docx_id"],"revision":edited["revision"],"destination":destination})).await;
        let saved_bytes = std::fs::read(destination).unwrap();
        let reopened = DocxDocument::open(saved_bytes.clone()).unwrap();
        assert_eq!(reopened.descriptor().images.len(), 1);
        let mut package = zip::ZipArchive::new(std::io::Cursor::new(saved_bytes)).unwrap();
        let mut embedded = Vec::new();
        package
            .by_name("word/media/image1.png")
            .unwrap()
            .read_to_end(&mut embedded)
            .unwrap();
        assert_eq!(embedded, image_bytes);
        assert_eq!(std::fs::read(&source).unwrap(), original);
        assert_eq!(std::fs::read(&chart).unwrap(), image_bytes);
    }
}
