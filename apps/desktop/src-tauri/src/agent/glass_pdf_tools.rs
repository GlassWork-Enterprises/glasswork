//! GlassWork policy adapter for the canonical GlassPDF tools
//! (`glasspdf-agent`): `open_pdf`, `inspect_pdf`, `apply_pdf_edits`,
//! `verify_pdf_edits` and `save_pdf`. One server belongs to one run. The SDK
//! owns revision-bound semantics, receipts and re-verification; this adapter
//! owns filesystem scope, versioned publication, the run's Stop, OCR and
//! durable audit.
//!
//! No password reaches this host: GlassWork keeps none (the reader's prompt
//! unlocks a document for the reader only), so a user-password PDF answers
//! `password_required` here.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use async_trait::async_trait;
use glasspdf_agent::{
    PdfOcrPage, PdfOcrText, PdfOutputRef, PdfToolAction, PdfToolHost, PdfToolIntent, PdfToolLimits,
    PdfToolServer, PdfToolTrace, MAX_REFERENCE_BYTES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::office_support::OfficeToolContext;
use super::tool_gate::{AdmittedCall, PublicationRefusalCheck};
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::ToolCategory;
use crate::glass_pdf::{PdfDocument, PdfHooks, PdfLimits, PdfRevision};
use crate::security::sandbox::{FileOperation, FileSandbox};
use crate::storage::artifact_versions::{
    next_available_versioned_path, publish_artifact_with_validation, refuse_source_overwrite,
    ArtifactPublication,
};

pub type SharedPdfServer = Arc<Mutex<PdfToolServer<GlassWorkPdfHost>>>;

pub struct GlassWorkPdfHost {
    context: OfficeToolContext,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
    /// The run's Stop, bound to every document the server opens, verifies
    /// and saves, and to this host's OCR renders.
    hooks: Arc<dyn PdfHooks>,
    /// Whether this machine has an OCR engine, read once when the run
    /// starts ([`crate::document_extract::ocr_available`]).
    ocr: bool,
    /// The call `GlassPdfTool::execute` is running, as the gate judged it.
    /// Set only around the server call; a publication without one is refused.
    admitted: Option<AdmittedCall>,
}

/// The run's server: handles are namespaced by `run_id`, and every page
/// walk ends at the next page once `run_stop` (the run's Stop) is raised.
pub(crate) fn server(
    sandbox: Arc<Mutex<FileSandbox>>,
    cwd: Option<String>,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
    run_stop: &Arc<AtomicBool>,
) -> SharedPdfServer {
    server_with(
        sandbox,
        cwd,
        session_id,
        run_id,
        publications,
        crate::glass_pdf::hooks_for(Some(run_stop)),
        crate::document_extract::ocr_available(),
    )
}

/// [`server`] with its hooks and OCR given, for tests and recordings that
/// pin the clock, ids or OCR availability instead of reading the machine.
pub(super) fn server_with(
    sandbox: Arc<Mutex<FileSandbox>>,
    cwd: Option<String>,
    session_id: String,
    run_id: String,
    publications: Arc<PublicationRefusalCheck>,
    hooks: Arc<dyn PdfHooks>,
    ocr: bool,
) -> SharedPdfServer {
    Arc::new(Mutex::new(PdfToolServer::with_session_id(
        GlassWorkPdfHost {
            context: OfficeToolContext::new(sandbox, cwd),
            session_id,
            run_id: run_id.clone(),
            publications,
            hooks,
            ocr,
            admitted: None,
        },
        PdfToolLimits::default(),
        run_id,
    )))
}

fn has_extension(path: &Path, allowed: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            allowed
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

/// Read at most `limit` bytes of a regular file, refusing one that is (or
/// grows) larger, before retaining any of it.
fn read_capped(path: &Path, limit: u64, what: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| {
        format!(
            "Could not open {what} {}: {}",
            path.display(),
            crate::utils::describe_read_error(&error)
        )
    })?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(format!(
            "{what} must be a regular file no larger than {limit} bytes"
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "{what} grew beyond {limit} bytes while it was read"
        ));
    }
    Ok(bytes)
}

impl GlassWorkPdfHost {
    /// Where a save lands: the requested destination, or the source's next
    /// free `_vNN` sibling.
    fn destination(&self, intent: &PdfToolIntent) -> PathBuf {
        match &intent.destination {
            Some(destination) => self.context.resolve(destination),
            None => next_available_versioned_path(&self.context.resolve(&intent.source)),
        }
    }

    fn source_path(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self.context.resolve(reference);
        self.context.check(&path, FileOperation::Read)?;
        if !has_extension(&path, &["pdf"]) {
            return Err("open_pdf opens .pdf sources".into());
        }
        Ok(path)
    }

    fn asset_path(&self, reference: &str) -> Result<PathBuf, String> {
        let path = self.context.resolve(reference);
        self.context.check(&path, FileOperation::Read)?;
        if !has_extension(&path, &["png", "jpg", "jpeg"]) {
            return Err("stamp_image assets must be .png, .jpg or .jpeg files".into());
        }
        Ok(path)
    }

    fn read_source(&self, reference: &str) -> Result<Vec<u8>, String> {
        read_capped(
            &self.source_path(reference)?,
            PdfToolLimits::default().max_retained_bytes as u64,
            "PDF source",
        )
    }
}

impl PdfToolHost for GlassWorkPdfHost {
    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String> {
        self.source_path(&intent.source)?;
        for reference in &intent.asset_sources {
            self.asset_path(reference)?;
        }
        if intent.action == PdfToolAction::Save {
            let destination = self.destination(intent);
            self.context.check(&destination, FileOperation::Write)?;
            if !has_extension(&destination, &["pdf"]) {
                return Err("save_pdf destination must end in .pdf".into());
            }
            refuse_source_overwrite(&self.context.resolve(&intent.source), &destination)?;
        }
        Ok(())
    }

    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.read_source(reference)
    }

    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        read_capped(
            &self.asset_path(reference)?,
            max_bytes as u64,
            "Image asset",
        )
    }

    fn write_output(
        &mut self,
        intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String> {
        self.authorize(intent)?;
        if let Some(revision) = &intent.source_revision {
            if &PdfRevision::of(&self.read_source(&intent.source)?) != revision {
                return Err(
                    "The source file changed outside this run; open it again before saving".into(),
                );
            }
        }
        let destination = self.destination(intent);
        let admitted = self
            .admitted
            .as_ref()
            .ok_or("Publication refused: no admitted tool call is running")?;
        // A version takes its source's mode: a private source stays private.
        let mode_source = self.context.resolve(&intent.source);
        let (published, ()) = publish_artifact_with_validation(
            &destination,
            ArtifactPublication::NewVersion,
            Some(&mode_source),
            |staging| std::fs::write(staging, bytes).map_err(|error| error.to_string()),
            |candidate| {
                self.publications.check(admitted, candidate)?;
                let encoded = serde_json::to_vec(&candidate.to_string_lossy())
                    .map_err(|error| error.to_string())?;
                if encoded.len() > MAX_REFERENCE_BYTES {
                    return Err(format!(
                        "The output path exceeds the GlassPDF {MAX_REFERENCE_BYTES}-byte reference limit"
                    ));
                }
                Ok(())
            },
        )?;
        Ok(PdfOutputRef {
            reference: published.to_string_lossy().into_owned(),
            revision: PdfRevision::of(bytes),
        })
    }

    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String> {
        let details = serde_json::to_string(&json!({ "run_id": self.run_id, "trace": trace }))
            .map_err(|error| error.to_string())?;
        crate::storage::trust_store::save_audit_entry(
            &self.session_id,
            &trace.tool,
            "GlassPDF canonical tool",
            if trace.result.get("error").is_some() {
                "Failed"
            } else {
                "Completed"
            },
            Some(&details),
        )
        .map_err(|error| format!("Could not persist GlassPDF trace: {error}"))
    }

    fn hooks(&self) -> Arc<dyn PdfHooks> {
        self.hooks.clone()
    }

    /// The packaged OCR engine (macOS Vision), else Tesseract on `PATH`: the
    /// Poppler/Tesseract fallback stays, gated on what this machine has.
    fn advertises_ocr(&self) -> bool {
        self.ocr
    }

    /// Renders exactly `pages` through GlassPDF and recognizes each one.
    fn ocr(&mut self, pdf: &[u8], pages: &[u32]) -> Result<PdfOcrText, String> {
        let document = PdfDocument::open_with_hooks(pdf.to_vec(), self.hooks.clone())
            .map_err(|error| error.message)?;
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        let mut engines = std::collections::BTreeSet::new();
        let mut recognized = Vec::with_capacity(pages.len());
        for &page in pages {
            let png = document
                .render_page(page as usize, PdfLimits::CURRENT.max_render_width_px)
                .map_err(|error| error.message)?;
            let image = scratch.path().join(format!("page-{page}.png"));
            std::fs::write(&image, png).map_err(|error| error.to_string())?;
            let (text, engine) = crate::document_extract::ocr_page_image(&image)
                .map_err(|error| format!("Could not OCR page {page}: {error}"))?;
            engines.insert(engine);
            recognized.push(PdfOcrPage { page, text });
        }
        Ok(PdfOcrText {
            engine: engines.into_iter().collect::<Vec<_>>().join("+"),
            pages: recognized,
        })
    }
}

/// GlassWork's destination policy, which the SDK leaves to its host.
const SAVE_POLICY: &str = " GlassWork defaults to the next sibling version of the source \
    (report.pdf -> report_v02.pdf) and never overwrites an existing file or the source.";

/// The SDK owns each tool's description and schema; this adapter forwards them.
fn catalog_entry(name: &str) -> Value {
    glasspdf_agent::tool_catalog()
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == name).cloned())
        .expect("registered canonical GlassPDF tool")
}

pub struct GlassPdfTool {
    name: &'static str,
    description: String,
    server: SharedPdfServer,
}

impl GlassPdfTool {
    pub fn new(name: &'static str, server: SharedPdfServer) -> Self {
        let mut description = catalog_entry(name)["description"]
            .as_str()
            .expect("canonical GlassPDF description")
            .to_string();
        if name == "save_pdf" {
            description.push_str(SAVE_POLICY);
        }
        Self {
            name,
            description,
            server,
        }
    }
}

/// A render's PNG leaves the text the model reads and rides as an image
/// attachment, as the SDK's MCP session serves it: base64 in the text
/// would spend the context on bytes the model cannot see.
fn attach_render(value: &mut Value) -> Option<Vec<crate::llm::ImageContent>> {
    let image = value.get_mut("image")?.as_object_mut()?;
    let data = image.remove("data_base64")?.as_str()?.to_string();
    let media_type = image.get("media_type")?.as_str()?.to_string();
    image.insert("attached".into(), json!(true));
    Some(vec![crate::llm::ImageContent { media_type, data }])
}

#[async_trait]
impl Tool for GlassPdfTool {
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
        if matches!(self.name, "apply_pdf_edits" | "save_pdf") {
            ToolCategory::Write
        } else {
            ToolCategory::Read
        }
    }
    fn side_effects(&self) -> &str {
        if self.name == "save_pdf" {
            "Publishes a new versioned PDF and records its audit trace."
        } else {
            "Retains run-scoped document state and records its audit trace."
        }
    }
    fn intent(&self, input: &Value) -> ToolIntent {
        let mut intent = ToolIntent::new(self.category());
        let server = self.server.lock();
        let Ok(core) = server.intent_for(self.name, input) else {
            return intent;
        };
        intent = intent.touching(&core.source, FileOperation::Read);
        for asset in &core.asset_sources {
            intent = intent.touching(asset, FileOperation::Read);
        }
        if core.action == PdfToolAction::Save {
            let destination = server.host().destination(&core);
            intent = intent.touching(destination.to_string_lossy(), FileOperation::Write);
        }
        intent
    }
    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "invalid GlassPDF request",
            markers: &["\"code\":\"invalid_request\""],
            recovery_hint: "Open with open_pdf, then copy its pdf_id and revision into the generated inspect/apply/verify/save schemas; do not guess stale revisions or fields.",
            preserve_original: true,
        })
    }
    async fn execute(&self, input: Value) -> ToolResult {
        if let Some(error) = super::office_support::misplaced_inspect_request(self.name, &input) {
            return ToolResult::error(error);
        }
        // Captured before the call: the input the gate judged.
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
                // The common artifact watcher consumes a top-level path; the
                // SDK result keeps output.reference for portable replay.
                if let Some(path) = value.pointer("/output/reference").cloned() {
                    value["path"] = path;
                }
                let images = attach_render(&mut value);
                ToolResult::ok(value).with_images(images)
            }
            Ok(Err(error)) => ToolResult::error(
                serde_json::to_string(&error).unwrap_or_else(|_| error.message.clone()),
            ),
            Err(error) => ToolResult::error(format!("GlassPDF worker failed: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tool_gate::{ToolGate, ToolGateDecision};
    use super::super::types::PermissionMode;
    use super::*;
    use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};
    use crate::security::TrustManager;
    use glasspdf_agent::conformance::{cassette_diff, cassettes, run_cassette, CassetteHooks};

    const MEMORY: &str = "memory://";

    fn corpus(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/pdf")
            .join(name)
    }

    /// A workspace holding `corpus` files under their given names, and a
    /// server over it in `mode`, with the hooks and OCR flag given.
    fn setup_with(
        files: &[(&str, &str)],
        mode: PermissionMode,
        trust: Arc<Mutex<TrustManager>>,
        run_id: &str,
        hooks: Arc<dyn PdfHooks>,
        ocr: bool,
    ) -> (tempfile::TempDir, SharedPdfServer) {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in files {
            std::fs::copy(corpus(source), dir.path().join(name)).unwrap();
        }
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
        let server = server_with(
            sandbox,
            Some(dir.path().to_string_lossy().into()),
            session_id,
            run_id.to_string(),
            publications,
            hooks,
            ocr,
        );
        (dir, server)
    }

    /// The filled form as `form.pdf`, or `None` (Skipping) without PDFium.
    fn setup() -> Option<(tempfile::TempDir, SharedPdfServer)> {
        setup_policy(
            PermissionMode::Auto,
            Arc::new(Mutex::new(TrustManager::new())),
        )
    }

    fn setup_policy(
        mode: PermissionMode,
        trust: Arc<Mutex<TrustManager>>,
    ) -> Option<(tempfile::TempDir, SharedPdfServer)> {
        crate::glass_pdf::pdfium_or_skip(
            PdfDocument::open(std::fs::read(corpus("generated/filled-form.pdf")).unwrap()),
            "the canonical PDF adapter",
        )?;
        Some(setup_with(
            &[("form.pdf", "generated/filled-form.pdf")],
            mode,
            trust,
            &uuid::Uuid::new_v4().to_string(),
            crate::glass_pdf::hooks_for(None),
            false,
        ))
    }

    async fn call(server: &SharedPdfServer, name: &'static str, input: Value) -> Value {
        let result = GlassPdfTool::new(name, server.clone()).execute(input).await;
        assert!(result.success, "{name}: {:?}", result.error);
        let value: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert!(value.get("audit_error").is_none(), "{value}");
        value
    }

    #[tokio::test]
    async fn misplaced_inspect_request_names_generic_tool_without_reading_or_masking_validation() {
        let (_dir, server) = setup_with(
            &[],
            PermissionMode::Auto,
            Arc::new(Mutex::new(TrustManager::new())),
            "misplaced-inspect",
            crate::glass_pdf::hooks_for(None),
            false,
        );
        let tool = GlassPdfTool::new("inspect_pdf", server.clone());
        let result = tool
            .execute(json!({"target":"/missing/file.pdf", "request":{"type":"verify"}}))
            .await;
        assert!(!result.success);
        assert!(result.output.is_none());
        let error: Value = serde_json::from_str(&result.error.unwrap()).unwrap();
        assert_eq!(error["code"], "invalid_request");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("tool named `inspect`"), "{message}");
        assert!(
            message
                .contains(r#"{"target":"/absolute/path/to/file.pdf","request":{"type":"verify"}}"#),
            "{message}"
        );
        let canonical =
            json!({"pdf_id":"missing", "revision":"missing", "query":{"kind":"describe"}});
        let expected = serde_json::to_string(
            &server
                .lock()
                .call("inspect_pdf", canonical.clone())
                .unwrap_err(),
        )
        .unwrap();
        assert_eq!(
            tool.execute(canonical).await.error.as_deref(),
            Some(expected.as_str())
        );
    }

    async fn fill(server: &SharedPdfServer, opened: &Value, value: &str) -> Value {
        call(
            server,
            "apply_pdf_edits",
            json!({"pdf_id": opened["pdf_id"], "transaction": {"base_revision": opened["revision"],
                "edits": [{"op": "fill_form", "fields": {"Name": value}}]}}),
        )
        .await
    }

    /// The whole canonical flow through GlassWork's policy: one revision-
    /// bound handle, a verified edit that stays retained until save, and a
    /// save that publishes the next `_vNN` sibling with exactly the
    /// revision it reports, leaving the source untouched. Save's intent
    /// declares that sibling before the call, as the gate needs.
    #[tokio::test]
    async fn canonical_tools_share_one_revision_bound_session_and_publish_verified_bytes() {
        let Some((dir, server)) = setup() else {
            return;
        };
        let source = dir.path().join("form.pdf");
        let original = std::fs::read(&source).unwrap();
        let opened = call(&server, "open_pdf", json!({"source": "form.pdf"})).await;
        let forms = call(
            &server,
            "inspect_pdf",
            json!({"pdf_id": opened["pdf_id"],
            "revision": opened["revision"], "query": {"kind": "forms"}}),
        )
        .await;
        assert!(forms["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["name"] == "Name"));
        let edited = fill(&server, &opened, "Verified value").await;
        assert_ne!(edited["revision"], opened["revision"]);
        assert_eq!(edited["completion_state"], "edited_not_saved");
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let verified = call(
            &server,
            "verify_pdf_edits",
            json!({"pdf_id": opened["pdf_id"], "revision": edited["revision"]}),
        )
        .await;
        assert_eq!(verified["status"], "verified");
        let save = json!({"pdf_id": opened["pdf_id"], "revision": edited["revision"]});
        let intent = GlassPdfTool::new("save_pdf", server.clone()).intent(&save);
        assert!(intent
            .paths
            .iter()
            .any(|path| path.operation == FileOperation::Write
                && path.path.ends_with("form_v02.pdf")));
        assert!(intent
            .paths
            .iter()
            .any(|path| path.operation == FileOperation::Read && path.path == "form.pdf"));
        let saved = call(&server, "save_pdf", save).await;
        let output = saved["path"].as_str().unwrap();
        assert!(output.ends_with("form_v02.pdf"), "{output}");
        assert_eq!(saved["output"]["reference"], saved["path"]);
        let written = std::fs::read(output).unwrap();
        assert_eq!(
            serde_json::to_value(PdfRevision::of(&written)).unwrap(),
            saved["revision"]
        );
        let reopened = PdfDocument::open(written).unwrap();
        let field = reopened
            .form_fields()
            .unwrap()
            .into_iter()
            .find(|field| field.name == "Name")
            .unwrap();
        assert_eq!(field.value.as_deref(), Some("Verified value"));
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }

    /// The live W-9 follow-up: a saved fill that ticked a box gave every
    /// text widget an appearance, and the next fill of the saved file
    /// changes a text field and verifies instead of failing on the stale
    /// appearance.
    #[tokio::test]
    async fn a_saved_w9_text_field_refills_after_a_checkbox_fill() {
        let Some((dir, server)) = setup() else {
            return;
        };
        let source = dir.path().join("w9.pdf");
        std::fs::copy(corpus("real/fw9.pdf"), &source).unwrap();
        let page = "topmostSubform[0].Page1[0].";
        let city = format!("{page}Address_ReadOrder[0].f1_08[0]");
        let llc = format!("{page}Boxes3a-b_ReadOrder[0].c1_1[5]");
        let class = format!("{page}Boxes3a-b_ReadOrder[0].f1_03[0]");
        let fill_and_save = |file: &'static str, fields: Value| {
            let server = server.clone();
            async move {
                let opened = call(&server, "open_pdf", json!({"source": file})).await;
                let edited = call(
                    &server,
                    "apply_pdf_edits",
                    json!({"pdf_id": opened["pdf_id"], "transaction": {
                        "base_revision": opened["revision"],
                        "edits": [{"op": "fill_form", "fields": fields}]}}),
                )
                .await;
                let saved = call(
                    &server,
                    "save_pdf",
                    json!({"pdf_id": opened["pdf_id"], "revision": edited["revision"]}),
                )
                .await;
                saved["path"].as_str().unwrap().to_string()
            }
        };
        let v02 = fill_and_save("w9.pdf", json!({&llc: true, &city: "New York"})).await;
        assert!(v02.ends_with("w9_v02.pdf"), "{v02}");
        let v03 = fill_and_save(
            "w9_v02.pdf",
            json!({&city: "New York, NY 10001", &class: "S"}),
        )
        .await;
        assert!(v03.ends_with("w9_v03.pdf"), "{v03}");
        let reopened = PdfDocument::open(std::fs::read(&v03).unwrap()).unwrap();
        let fields = reopened.form_fields().unwrap();
        let value = |name: &str| {
            fields
                .iter()
                .find(|field| field.name == name)
                .and_then(|field| field.value.clone())
        };
        assert_eq!(value(&city).as_deref(), Some("New York, NY 10001"));
        assert_eq!(value(&class).as_deref(), Some("S"));
        assert_eq!(value(&llc).as_deref(), Some("true"));
    }

    /// Save refuses the source under any spelling, a non-PDF destination,
    /// and a source that changed on disk since it was opened; none of
    /// them publishes a file.
    #[tokio::test]
    async fn stale_source_source_alias_and_foreign_extension_refuse_before_publication() {
        let Some((dir, server)) = setup() else {
            return;
        };
        let opened = call(&server, "open_pdf", json!({"source": "form.pdf"})).await;
        let edited = fill(&server, &opened, "Changed").await;
        let save = GlassPdfTool::new("save_pdf", server.clone());
        for (destination, refusal) in [
            ("form.pdf", "overwrite"),
            ("./form.pdf", "overwrite"),
            ("form.txt", "must end in .pdf"),
        ] {
            let result = save
                .execute(
                    json!({"pdf_id": opened["pdf_id"], "revision": edited["revision"],
                "destination": destination}),
                )
                .await;
            let error = result.error.unwrap_or_default();
            assert!(
                !result.success && error.contains(refusal),
                "{destination}: {error}"
            );
            assert!(error.contains("\"code\":\"host_refused\""), "{error}");
        }
        assert!(!dir.path().join("form.txt").exists());
        std::fs::write(
            dir.path().join("form.pdf"),
            b"%PDF-1.4 replaced outside the run",
        )
        .unwrap();
        let result = save
            .execute(json!({"pdf_id": opened["pdf_id"], "revision": edited["revision"]}))
            .await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("changed outside"));
        assert!(!dir.path().join("form_v02.pdf").exists());
    }

    /// The predicted `_vNN` name is what the gate judged. If another
    /// writer takes it first, the allocator's next candidate is re-judged,
    /// and a denied one is never published.
    #[tokio::test]
    async fn save_refuses_the_actual_denied_candidate_after_the_predicted_name_is_taken() {
        let trust = Arc::new(Mutex::new(TrustManager::new()));
        let Some((dir, server)) = setup_policy(PermissionMode::Auto, trust.clone()) else {
            return;
        };
        let opened = call(&server, "open_pdf", json!({"source": "form.pdf"})).await;
        let occupied = dir.path().join("form_v02.pdf");
        let denied = dir.path().join("form_v03.pdf");
        trust
            .lock()
            .add_resource_policy(
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Deny,
                denied.to_string_lossy().into(),
            )
            .unwrap();
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig {
                permission_mode: Some(PermissionMode::Auto),
                working_directory: Some(dir.path().to_string_lossy().into()),
                ..Default::default()
            },
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        );
        let save = GlassPdfTool::new("save_pdf", server.clone());
        let input = json!({"pdf_id": opened["pdf_id"], "revision": opened["revision"]});
        assert!(matches!(
            gate.decision(&save, &input, &save.intent(&input)),
            ToolGateDecision::Allowed
        ));
        std::fs::write(&occupied, b"Other writer's version").unwrap();
        let result = save.execute(input).await;
        assert!(
            !result.success,
            "the denied candidate was published: {:?}",
            result.output
        );
        assert!(!denied.exists());
        assert_eq!(std::fs::read(&occupied).unwrap(), b"Other writer's version");
    }

    /// A handle's source reaches the normal read policy on every call that
    /// names only a `pdf_id`, and a stamp's image is read through the same
    /// file policy: a secret-shaped path is refused before any read, and a
    /// denied source is denied by the gate despite forged wire metadata.
    #[tokio::test]
    async fn retained_sources_and_stamp_assets_reach_the_normal_policy() {
        let Some((dir, server)) = setup() else {
            return;
        };
        let opened = call(&server, "open_pdf", json!({"source": "form.pdf"})).await;
        for (name, request) in [
            (
                "inspect_pdf",
                json!({"pdf_id": opened["pdf_id"], "revision": opened["revision"], "query": {"kind": "describe"}}),
            ),
            (
                "apply_pdf_edits",
                json!({"pdf_id": opened["pdf_id"], "transaction": {"base_revision": opened["revision"], "edits": []}}),
            ),
            (
                "verify_pdf_edits",
                json!({"pdf_id": opened["pdf_id"], "revision": opened["revision"]}),
            ),
        ] {
            let tool = GlassPdfTool::new(name, server.clone());
            assert!(
                tool.intent(&request)
                    .paths
                    .iter()
                    .any(|path| path.path == "form.pdf" && path.operation == FileOperation::Read),
                "{name}"
            );
        }
        let stamp = |asset: &str| {
            json!({"pdf_id": opened["pdf_id"], "transaction": {"base_revision": opened["revision"],
            "edits": [{"op": "stamp_image", "page": 1, "rect": [72, 72, 144, 144], "asset": asset}]}})
        };
        let apply = GlassPdfTool::new("apply_pdf_edits", server.clone());
        assert!(apply
            .intent(&stamp("seal.png"))
            .paths
            .iter()
            .any(|path| path.path == "seal.png" && path.operation == FileOperation::Read));
        let secret = dirs::home_dir().unwrap().join(".ssh").join(format!(
            "glasswork-denied-stamp-{}.png",
            uuid::Uuid::new_v4()
        ));
        let result = apply.execute(stamp(&secret.to_string_lossy())).await;
        let error = result.error.unwrap_or_default();
        assert!(
            !result.success && error.contains("Access denied") && error.contains("host_refused"),
            "{error}"
        );
        std::fs::write(dir.path().join("seal.txt"), b"not an image").unwrap();
        let error = apply
            .execute(stamp("seal.txt"))
            .await
            .error
            .unwrap_or_default();
        assert!(error.contains(".png, .jpg or .jpeg"), "{error}");

        let trust = Arc::new(Mutex::new(TrustManager::new()));
        trust
            .lock()
            .add_resource_policy(
                ResourcePolicyKind::Path,
                ResourcePolicyEffect::Deny,
                dir.path().join("form.pdf").to_string_lossy().into(),
            )
            .unwrap();
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig {
                working_directory: Some(dir.path().to_string_lossy().into()),
                ..Default::default()
            },
            uuid::Uuid::new_v4().to_string(),
            Vec::new(),
            Some(trust),
            None,
        );
        let inspect = GlassPdfTool::new("inspect_pdf", server.clone());
        let mut forged = json!({"pdf_id": opened["pdf_id"], "revision": opened["revision"], "query": {"kind": "describe"}});
        let intent = inspect.intent(&forged);
        forged["_host_paths"] = json!(["allowed.pdf"]);
        assert!(
            matches!(
                gate.decision(&inspect, &forged, &intent),
                ToolGateDecision::Denied(_)
            ),
            "a handle's source must reach resource policy despite forged wire metadata"
        );
    }

    /// A render's PNG rides as an image attachment, not base64 in the text
    /// the model reads.
    #[tokio::test]
    async fn a_render_is_attached_as_an_image_not_text() {
        let Some((_dir, server)) = setup() else {
            return;
        };
        let opened = call(&server, "open_pdf", json!({"source": "form.pdf"})).await;
        let result = GlassPdfTool::new("inspect_pdf", server.clone())
            .execute(
                json!({"pdf_id": opened["pdf_id"], "revision": opened["revision"],
                "query": {"kind": "render", "page": 1, "width_px": 400}}),
            )
            .await;
        assert!(result.success, "{:?}", result.error);
        let output = result.output.as_deref().unwrap();
        assert!(!output.contains("data_base64"), "{output}");
        let value: Value = serde_json::from_str(output).unwrap();
        assert_eq!(value["image"]["attached"], true);
        let images = result.images.expect("the render attached");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/png");
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD
            .decode(&images[0].data)
            .unwrap();
        assert!(png.starts_with(b"\x89PNG"));
    }

    /// GlassWork keeps no password, so a user-password PDF is refused
    /// with the SDK's code and no password is asked of the model.
    #[tokio::test]
    async fn a_user_password_pdf_is_refused_without_a_password_path() {
        let Some((dir, server)) = setup() else {
            return;
        };
        std::fs::copy(
            corpus("generated/encrypted-user.pdf"),
            dir.path().join("locked.pdf"),
        )
        .unwrap();
        let result = GlassPdfTool::new("open_pdf", server.clone())
            .execute(json!({"source": "locked.pdf"}))
            .await;
        assert!(result
            .error
            .unwrap_or_default()
            .contains("\"code\":\"password_required\""));
        let schema = GlassPdfTool::new("open_pdf", server).parameters_schema();
        assert!(!schema.to_string().contains("password\":"), "{schema}");
    }

    /// The run's Stop reaches the canonical tools through the constructor
    /// the run host calls: with the flag raised the 120-page `long.pdf`
    /// does not open; unraised, it does.
    #[tokio::test]
    async fn a_raised_run_stop_ends_the_canonical_open() {
        if crate::glass_pdf::pdfium_or_skip(
            PdfDocument::open(std::fs::read(corpus("generated/long.pdf")).unwrap()),
            "the canonical run Stop",
        )
        .is_none()
        {
            return;
        }
        for raised in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::copy(corpus("generated/long.pdf"), dir.path().join("long.pdf")).unwrap();
            let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
                .path()
                .to_path_buf()])));
            let publications = Arc::new(PublicationRefusalCheck::new(
                Default::default(),
                "stop-session".into(),
                Arc::new(Mutex::new(TrustManager::new())),
                sandbox.clone(),
            ));
            let flag = Arc::new(AtomicBool::new(raised));
            // The production constructor, as the run host calls it.
            let server = server(
                sandbox,
                Some(dir.path().to_string_lossy().into()),
                "stop-session".into(),
                "stop-run".into(),
                publications,
                &flag,
            );
            let result = GlassPdfTool::new("open_pdf", server)
                .execute(json!({"source": "long.pdf"}))
                .await;
            if raised {
                let error = result.error.unwrap_or_default();
                assert!(error.contains("\"code\":\"cancelled\""), "{error}");
            } else {
                assert!(result.success, "{:?}", result.error);
            }
        }
    }

    /// The host's OCR reads exactly the pages asked, names its engine, and
    /// `open_pdf` advertises it only when this machine has one.
    #[tokio::test]
    async fn host_ocr_reads_exactly_the_pages_asked_and_is_advertised_only_when_present() {
        if crate::glass_pdf::pdfium_or_skip(
            PdfDocument::open(std::fs::read(corpus("generated/image-only.pdf")).unwrap()),
            "the host OCR",
        )
        .is_none()
        {
            return;
        }
        for ocr in [false, true] {
            let (_dir, server) = setup_with(
                &[("scan.pdf", "generated/image-only.pdf")],
                PermissionMode::Auto,
                Arc::new(Mutex::new(TrustManager::new())),
                "ocr-run",
                crate::glass_pdf::hooks_for(None),
                ocr,
            );
            let opened = call(&server, "open_pdf", json!({"source": "scan.pdf"})).await;
            assert_eq!(opened["capabilities"]["ocr"], ocr);
            let result = GlassPdfTool::new("inspect_pdf", server.clone())
                .execute(
                    json!({"pdf_id": opened["pdf_id"], "revision": opened["revision"],
                    "query": {"kind": "ocr", "pages": [1]}}),
                )
                .await;
            if !ocr {
                assert!(result
                    .error
                    .unwrap_or_default()
                    .contains("\"code\":\"unsupported\""));
                continue;
            }
            if !crate::document_extract::ocr_available() {
                eprintln!("UNVERIFIED host OCR: no OCR engine on this machine");
                continue;
            }
            assert!(result.success, "{:?}", result.error);
            let value: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
            assert_eq!(value["items"].as_array().unwrap().len(), 1, "{value}");
            assert_eq!(value["items"][0]["page"], 1);
            assert!(
                value["warnings"][0].as_str().unwrap().contains("OCR ("),
                "{value}"
            );
        }
    }

    #[test]
    fn descriptions_and_schemas_are_the_sdk_catalog_entries() {
        let (_dir, server) = setup_with(
            &[],
            PermissionMode::Auto,
            Arc::new(Mutex::new(TrustManager::new())),
            "catalog-run",
            crate::glass_pdf::hooks_for(None),
            false,
        );
        for entry in glasspdf_agent::tool_catalog().as_array().unwrap() {
            let name = glasspdf_agent::TOOL_NAMES
                .into_iter()
                .find(|name| entry["name"] == *name)
                .unwrap();
            let tool = GlassPdfTool::new(name, server.clone());
            let sdk = entry["description"].as_str().unwrap();
            assert!(
                tool.description().starts_with(sdk),
                "{name} must forward the SDK description"
            );
            assert_eq!(tool.parameters_schema(), entry["inputSchema"]);
            let registered = super::super::tool_registry::find_tool(name).expect("registered");
            assert_eq!(registered.category, tool.category(), "{name}");
        }
    }

    /// `memory://NAME` as this host's workspace-relative `NAME`, at any
    /// depth.
    fn translate(value: &Value) -> Value {
        match value {
            Value::String(text) => json!(text.strip_prefix(MEMORY).unwrap_or(text)),
            Value::Array(values) => Value::Array(values.iter().map(translate).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), translate(value)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// The SDK's keyless conformance cassettes, replayed through GlassWork's
    /// adapter: each canonical call goes through `GlassPdfTool::execute`
    /// (the gate-shaped admitted call, the sandbox, versioned publication
    /// and the audit trace) and must return the SDK's golden. Only what is
    /// the host's own differs, and is checked before it is named as the
    /// in-memory host named it: references are workspace paths
    /// (`fw9.pdf` for `memory://fw9.pdf`), a save with no destination
    /// publishes `<stem>_vNN.pdf` beside its source (`memory://out/N`
    /// there) holding exactly the revision it reports, and the tool
    /// result's top-level `path` repeats `output.reference` for the
    /// artifact watcher. A name GlassWork never registers (`pdf_edit`) goes
    /// to the server directly, as no GlassWork tool can carry it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sdk_conformance_cassettes_replay_through_the_glasswork_host() {
        if crate::glass_pdf::pdfium_or_skip(
            PdfDocument::open(std::fs::read(corpus("generated/filled-form.pdf")).unwrap()),
            "the SDK cassettes through the GlassWork host",
        )
        .is_none()
        {
            return;
        }
        for cassette in cassettes().unwrap() {
            let files: Vec<(String, String)> = cassette
                .host
                .sources
                .iter()
                .map(|(reference, corpus)| {
                    (
                        reference.strip_prefix(MEMORY).unwrap().to_string(),
                        corpus.clone(),
                    )
                })
                .collect();
            let files: Vec<(&str, &str)> = files
                .iter()
                .map(|(name, corpus)| (name.as_str(), corpus.as_str()))
                .collect();
            let (dir, server) = setup_with(
                &files,
                PermissionMode::Auto,
                Arc::new(Mutex::new(TrustManager::new())),
                &cassette.session_id,
                Arc::new(CassetteHooks::new(&cassette.host)),
                false,
            );
            let mut translated = cassette.clone();
            for step in &mut translated.steps {
                step.request = translate(&step.request);
            }
            let runtime = tokio::runtime::Handle::current();
            let mut versions = 0;
            let steps = tokio::task::block_in_place(|| {
                run_cassette(&translated, |tool, arguments| {
                    let named = arguments.get("destination").is_some_and(|d| !d.is_null());
                    let Some(name) = glasspdf_agent::TOOL_NAMES
                        .into_iter()
                        .find(|name| *name == tool)
                    else {
                        return glasspdf_agent::conformance::outcome(
                            &server.lock().call(tool, arguments),
                        );
                    };
                    let result = runtime
                        .block_on(GlassPdfTool::new(name, server.clone()).execute(arguments));
                    let mut value = match (&result.output, &result.error) {
                        (Some(output), None) => serde_json::from_str::<Value>(output).unwrap(),
                        (_, Some(error)) => {
                            json!({"error": serde_json::from_str::<Value>(error).unwrap()})
                        }
                        _ => panic!("{tool}: an empty result"),
                    };
                    if let Some(reference) = value
                        .pointer("/output/reference")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                    {
                        assert_eq!(
                            value.as_object_mut().unwrap().remove("path"),
                            Some(json!(reference))
                        );
                        let published = std::fs::read(&reference).unwrap();
                        assert_eq!(
                            json!(PdfRevision::of(&published)),
                            value["output"]["revision"],
                            "{} published other bytes than it reports",
                            cassette.name
                        );
                        let relative = Path::new(&reference)
                            .strip_prefix(dir.path().canonicalize().unwrap())
                            .or_else(|_| Path::new(&reference).strip_prefix(dir.path()))
                            .unwrap_or_else(|_| panic!("{reference} is outside the workspace"))
                            .to_string_lossy()
                            .into_owned();
                        let golden = if named {
                            format!("{MEMORY}{relative}")
                        } else {
                            versions += 1;
                            assert!(
                                relative.ends_with(&format!("_v{:02}.pdf", versions + 1)),
                                "{relative}"
                            );
                            format!("{MEMORY}out/{versions}")
                        };
                        value["output"]["reference"] = json!(golden);
                    }
                    value
                })
            })
            .unwrap();
            let diff = cassette_diff(&translated.steps, &steps);
            assert!(diff.is_empty(), "{}:\n{}", cassette.name, diff.join("\n"));
        }
    }
}
