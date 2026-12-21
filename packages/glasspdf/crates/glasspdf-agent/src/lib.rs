//! Five canonical GlassPDF tools over the public `glasspdf-core`:
//! `open_pdf`, `inspect_pdf`, `apply_pdf_edits`, `verify_pdf_edits` and
//! `save_pdf`. Every handle is bound to a revision, and every mutation is a
//! typed, revision-guarded transaction with a receipt that is re-derived
//! before anything is published.
//!
//! Source resolution, passwords, authorization, image assets, OCR,
//! publication and audit are host capabilities ([`PdfToolHost`]); the crate
//! opens no path. A password never comes from tool input: a password a
//! model supplies is in its output, the provider's logs and every
//! transcript of the run, so no request type has a field for one, and the
//! trace a host records has any `password` key a caller sent redacted.
//!
//! [`McpSession`] serves the same tools over MCP, transport-neutral.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use glasspdf_core::{
    PdfDocument, PdfEditSession, PdfError, PdfErrorKind, PdfHooks, PdfLimits, PdfOperation,
    PdfPassword, PdfProgress, PdfRevision, PdfSessionLimits, PdfTransaction, PdfVerificationReport,
    PdfVerificationStatus, PdfVerificationSummary, SystemHooks,
};
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[cfg(feature = "conformance")]
pub mod conformance;
mod mcp;
pub use mcp::McpSession;

pub const TOOL_NAMES: [&str; 5] = [
    "open_pdf",
    "inspect_pdf",
    "apply_pdf_edits",
    "verify_pdf_edits",
    "save_pdf",
];
pub const CONTRACT_VERSION: u32 = 1;
/// Maximum JSON-encoded length of a host source, asset, destination or
/// published reference.
pub const MAX_REFERENCE_BYTES: usize = 4096;
/// Most records one `inspect_pdf` page returns; the result byte budget can
/// end a page earlier.
pub const MAX_INSPECT_LIMIT: usize = 100;
/// Most outline items and structure elements one read collects before it
/// reports `truncated`.
pub const MAX_READ_RECORDS: usize = 5000;
const MIB: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenPdfRequest {
    /// A host-resolved reference, never a path this crate interprets. An
    /// encrypted document's password comes from the host, never from here.
    pub source: String,
}

/// What `inspect_pdf` reads. Pages are 1-based. A kind without fields is
/// an empty struct, not a unit variant: serde ignores `deny_unknown_fields`
/// on an internally tagged unit variant, so `{"kind": "forms", "page": 2}`
/// would read every page's fields instead of being refused.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PdfQuery {
    /// Every page's number, label, size in points and intrinsic rotation.
    Describe {},
    /// The text layer, one record per page: `page` alone, or every page.
    /// Never OCR: an image-only page has empty text.
    Text {
        #[serde(default)]
        page: Option<u32>,
    },
    /// Text-layer matches with their boxes, at most the core's
    /// `max_search_results`.
    Search { query: String },
    /// One page as a PNG, `width_px` clamped to the tool's render width.
    Render { page: u32, width_px: u32 },
    /// One page's selectable text spans with their boxes (PDF points,
    /// bottom-left origin).
    Content { page: u32 },
    /// One page's link boxes and targets.
    Links { page: u32 },
    /// Every form field: name, kind, page, rect, value and what it accepts.
    Forms {},
    /// Every annotation (widgets and links included), or one page's.
    Annotations {
        #[serde(default)]
        page: Option<u32>,
    },
    /// One page's tagged structure elements, pre-order.
    Structure { page: u32 },
    /// The outline (bookmarks), depth first.
    Outline {},
    /// The `/Info` dictionary's standard entries.
    Metadata {},
    /// Encryption, `/P` permissions and the form's signature traits.
    Security {},
    /// The fonts every page draws text with, and whether each is embedded.
    Fonts {},
    /// Detected table candidates (glass-tabular's own camelCase records).
    Tables {},
    /// One page's image objects: box, pixel size and filters.
    Images { page: u32 },
    /// Text the host's OCR engine recognizes on `pages`; refused unless the
    /// host advertises OCR (`capabilities.ocr` in `open_pdf`).
    Ocr { pages: Vec<u32> },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectPdfRequest {
    pub pdf_id: String,
    pub revision: PdfRevision,
    pub query: PdfQuery,
    /// Omit for the first page; otherwise pass next_cursor verbatim. The
    /// token is bound to this handle, revision and complete query, not to
    /// the page size.
    #[serde(default)]
    pub cursor: Option<String>,
    /// At most 100 records; the result byte budget can end a page earlier.
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPdfEditsRequest {
    pub pdf_id: String,
    /// `base_revision` is required: copy the revision from the latest
    /// open, inspect or apply result.
    pub transaction: PdfTransaction,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyPdfEditsRequest {
    pub pdf_id: String,
    pub revision: PdfRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavePdfRequest {
    pub pdf_id: String,
    pub revision: PdfRevision,
    /// Omit to let the host choose its normal versioned destination.
    #[serde(default)]
    pub destination: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PdfToolAction {
    Open,
    Inspect,
    Apply,
    Verify,
    Save,
}

/// What a call reads and writes, for the host's policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfToolIntent {
    pub action: PdfToolAction,
    pub source: String,
    /// The image assets an apply's `stamp_image` edits name; hosts
    /// authorize these before any is resolved.
    #[serde(default)]
    pub asset_sources: Vec<String>,
    /// The source's revision as opened; `None` for the open itself.
    pub source_revision: Option<PdfRevision>,
    pub destination: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfOutputRef {
    pub reference: String,
    pub revision: PdfRevision,
}

/// One call as the host's audit records it: the request with any
/// `password` value redacted, and the result or error.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfToolTrace {
    pub contract_version: u32,
    pub tool: String,
    pub request: Value,
    pub result: Value,
}

/// Text a host's OCR engine recognized, named by the engine so a result
/// says where its text came from.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfOcrText {
    pub engine: String,
    pub pages: Vec<PdfOcrPage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfOcrPage {
    pub page: u32,
    pub text: String,
}

/// The host's side of the five tools. `authorize` is the one policy point:
/// it sees every source, asset and destination before the server resolves
/// or publishes anything, and its refusal is `host_refused`. Any other
/// host method's failure is `io`: the host could not do what it had
/// already allowed. On save, `source_revision` is the revision the source
/// had when opened: a host publishing over its source checks the file
/// still has it. Published references must fit [`MAX_REFERENCE_BYTES`].
/// Hosts own trace retention.
pub trait PdfToolHost {
    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String>;
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String>;
    /// The password for a source that needs one, asked only after an open
    /// without one reports `password_required`: the host's own prompt or
    /// keychain, never tool input. The default has none.
    fn password(&mut self, _reference: &str) -> Option<PdfPassword> {
        None
    }
    /// The bytes of an authorized PNG/JPEG asset a `stamp_image` names.
    /// Refuse more than `max_bytes` before reading further. The default
    /// resolves nothing.
    fn resolve_asset(&mut self, reference: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
        Err(format!(
            "This host resolves no image assets, so {reference:?} cannot be stamped"
        ))
    }
    fn write_output(
        &mut self,
        intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String>;
    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String>;
    /// Cancellation, progress, the clock and the ids a write stamps, bound
    /// to each document at open and to every document verify and save
    /// re-derive, so a Stop reaches their reads too. The server resolves
    /// `stamp_image` assets through [`resolve_asset`](Self::resolve_asset),
    /// never through these hooks' own `resolve_asset`.
    fn hooks(&self) -> Arc<dyn PdfHooks> {
        Arc::new(SystemHooks)
    }
    /// Whether [`ocr`](Self::ocr) recognizes text. `open_pdf` reports it as
    /// `capabilities.ocr`, and the `ocr` query is refused without it.
    fn advertises_ocr(&self) -> bool {
        false
    }
    /// Recognize the text of `pages` of `pdf`, exactly those pages.
    fn ocr(&mut self, _pdf: &[u8], _pages: &[u32]) -> Result<PdfOcrText, String> {
        Err("This host provides no OCR".into())
    }
}

/// Why a tool call failed. The first thirteen are the core's
/// [`PdfErrorKind`]s, one each; the last two are the server's own. Its
/// schema lists the wire names, which the conformance suite reads so no
/// code goes without a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PdfToolErrorCode {
    BackendUnavailable,
    Malformed,
    PasswordRequired,
    PasswordIncorrect,
    InvalidRequest,
    Unsupported,
    SignedRewriteRefused,
    EncryptedRewriteRefused,
    StaleRevision,
    LimitExceeded,
    Cancelled,
    Io,
    Backend,
    /// The host's `authorize` refused the call.
    HostRefused,
    /// An edit's own checks failed, or a save's re-derivation did, and
    /// nothing was committed or published; or the host reported another
    /// revision for bytes it had already published, and the message names
    /// that publication.
    VerificationFailed,
}

impl From<PdfErrorKind> for PdfToolErrorCode {
    fn from(kind: PdfErrorKind) -> Self {
        match kind {
            PdfErrorKind::BackendUnavailable => Self::BackendUnavailable,
            PdfErrorKind::Malformed => Self::Malformed,
            PdfErrorKind::PasswordRequired => Self::PasswordRequired,
            PdfErrorKind::PasswordIncorrect => Self::PasswordIncorrect,
            PdfErrorKind::InvalidRequest => Self::InvalidRequest,
            PdfErrorKind::Unsupported => Self::Unsupported,
            PdfErrorKind::SignedRewriteRefused => Self::SignedRewriteRefused,
            PdfErrorKind::EncryptedRewriteRefused => Self::EncryptedRewriteRefused,
            PdfErrorKind::StaleRevision => Self::StaleRevision,
            PdfErrorKind::LimitExceeded => Self::LimitExceeded,
            PdfErrorKind::Cancelled => Self::Cancelled,
            PdfErrorKind::Io => Self::Io,
            PdfErrorKind::Backend => Self::Backend,
        }
    }
}

/// A failed tool call: a code a caller branches on and a message for
/// people and models. No message carries a password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PdfToolError {
    pub code: PdfToolErrorCode,
    pub message: String,
}

impl PdfToolError {
    pub fn new(code: PdfToolErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<PdfError> for PdfToolError {
    fn from(error: PdfError) -> Self {
        Self::new(error.kind.into(), error.message)
    }
}

impl std::fmt::Display for PdfToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PdfToolError {}

/// The server's own budgets, on top of the core's [`PdfLimits`], which
/// `open_pdf` reports beside these.
#[derive(Debug, Clone, Serialize)]
pub struct PdfToolLimits {
    pub max_documents: usize,
    /// Bytes retained across every open handle: each handle's current
    /// revision, the revision before it (the replay base that verify and
    /// save re-derive from) and the image assets its last transaction
    /// stamped. PDFium's parse of each open document is not counted.
    pub max_retained_bytes: usize,
    /// Every result but a render's.
    pub max_result_bytes: usize,
    /// A render's PNG, measured before base64 encoding (which adds a
    /// third).
    pub max_render_bytes: usize,
    /// Renders are clamped to this width, and to the core's.
    pub max_render_width_px: u32,
    /// A request's JSON. The default fits a transaction of the most edits
    /// the core applies, each one overlay text as long as the core draws.
    /// The core does not bound an edit's own lists (an overlay's
    /// operations, a fill's fields, an annotate's annotations), so this
    /// budget, stricter than the core, is what bounds them. `stamp_image`
    /// names its image by host reference, so no request carries image
    /// bytes: the core's 8 MiB image limit (about 10.7 MiB as base64) never
    /// meets this budget.
    pub max_request_bytes: usize,
    /// Edits in one transaction; never more than the core applies.
    pub max_operations: usize,
}

impl Default for PdfToolLimits {
    fn default() -> Self {
        Self {
            max_documents: 16,
            max_retained_bytes: 512 * MIB,
            max_result_bytes: 64 * 1024,
            max_render_bytes: 2 * MIB,
            max_render_width_px: 1600,
            max_request_bytes: 2 * MIB,
            max_operations: PdfLimits::CURRENT.max_transaction_edits,
        }
    }
}

/// The hooks bound to one handle's documents: the host's, with the image
/// assets its last transaction named staged in place of the host hooks'
/// own resolver, so the replay that verify and save run resolves exactly
/// the bytes the edit stamped.
struct ToolHooks {
    host: Arc<dyn PdfHooks>,
    assets: Mutex<BTreeMap<String, Arc<[u8]>>>,
}

impl ToolHooks {
    fn staged_bytes(&self) -> usize {
        self.lock_assets().values().map(|bytes| bytes.len()).sum()
    }

    fn lock_assets(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<[u8]>>> {
        // A panic while staging leaves a map that is still whole.
        self.assets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stage(&self, assets: BTreeMap<String, Arc<[u8]>>) -> BTreeMap<String, Arc<[u8]>> {
        std::mem::replace(&mut *self.lock_assets(), assets)
    }
}

impl PdfHooks for ToolHooks {
    fn is_cancelled(&self) -> bool {
        self.host.is_cancelled()
    }
    fn progress(&self, progress: PdfProgress) {
        self.host.progress(progress)
    }
    fn now(&self) -> std::time::SystemTime {
        self.host.now()
    }
    fn new_annotation_id(&self) -> String {
        self.host.new_annotation_id()
    }
    fn resolve_asset(&self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, PdfError> {
        let assets = self.lock_assets();
        let bytes = assets.get(reference).ok_or_else(|| {
            PdfError::new(
                PdfErrorKind::InvalidRequest,
                format!("stamp_image asset {reference:?} was not resolved for this transaction"),
            )
        })?;
        if bytes.len() > max_bytes {
            return Err(PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!("stamp_image asset {reference:?} is over {max_bytes} bytes"),
            ));
        }
        Ok(bytes.to_vec())
    }
}

/// One open document. The session is the single owner of its revisions:
/// the current one, the one before it (history depth 1, since these tools
/// expose no undo and replay needs exactly that base) and the transaction
/// and receipt between them.
struct OpenPdf {
    session: PdfEditSession,
    hooks: Arc<ToolHooks>,
    source: String,
    source_revision: PdfRevision,
    opened_with_host_password: bool,
}

impl OpenPdf {
    fn retained_bytes(&self) -> usize {
        usize::try_from(self.session.retained_bytes())
            .unwrap_or(usize::MAX)
            .saturating_add(self.hooks.staged_bytes())
    }

    fn intent(&self, action: PdfToolAction, destination: Option<String>) -> PdfToolIntent {
        PdfToolIntent {
            action,
            source: self.source.clone(),
            asset_sources: Vec::new(),
            source_revision: Some(self.source_revision.clone()),
            destination,
        }
    }

    fn document(&self) -> &PdfDocument {
        self.session.current()
    }
}

/// Whether the current revision re-derives from its base, as verify and
/// save report it.
enum Rederived {
    /// No edit on this handle: the revision is the source as opened.
    Unedited,
    Report(PdfVerificationReport),
    /// The core cannot re-verify this transaction (a check addressing
    /// pages before an edit that moves them): a check that could not run.
    NotRun(String),
}

impl Rederived {
    fn of(entry: &OpenPdf) -> Result<Self, PdfToolError> {
        match entry.session.verify_current() {
            Ok(None) => Ok(Self::Unedited),
            Ok(Some(report)) => Ok(Self::Report(report)),
            Err(error) if error.kind == PdfErrorKind::Unsupported => Ok(Self::NotRun(format!(
                "The edit could not be re-verified: {error}"
            ))),
            Err(error) => Err(error.into()),
        }
    }

    /// `verified`, `incomplete`, `failed` or `unedited`.
    fn state(&self) -> &'static str {
        match self {
            Self::Unedited => "unedited",
            Self::NotRun(_) => "incomplete",
            Self::Report(report) => match report.status {
                PdfVerificationStatus::Passed => "verified",
                PdfVerificationStatus::Incomplete => "incomplete",
                PdfVerificationStatus::Failed => "failed",
            },
        }
    }

    fn warnings(&self) -> Vec<String> {
        match self {
            Self::Unedited => vec![
                "No edit on this handle to re-verify: this revision is the source as opened."
                    .into(),
            ],
            Self::NotRun(reason) => vec![reason.clone()],
            Self::Report(report) => report
                .coverage
                .checks_not_run
                .iter()
                .map(|check| format!("Not verified: {check}"))
                .collect(),
        }
    }
}

pub struct PdfToolServer<H: PdfToolHost> {
    host: H,
    documents: BTreeMap<String, OpenPdf>,
    next_id: u64,
    session_id: String,
    limits: PdfToolLimits,
}

impl<H: PdfToolHost> PdfToolServer<H> {
    pub fn new(host: H, limits: PdfToolLimits) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_SESSION: AtomicU64 = AtomicU64::new(0);
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let session_id = format!(
            "{time:x}-{:x}-{:x}",
            std::process::id(),
            NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
        );
        Self::with_session_id(host, limits, session_id)
    }

    /// A host may use its unique run id as the handle namespace. Reuse a
    /// namespace only for isolated deterministic replay of that same run.
    pub fn with_session_id(host: H, limits: PdfToolLimits, session_id: String) -> Self {
        Self {
            host,
            documents: BTreeMap::new(),
            next_id: 1,
            session_id,
            limits,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Drop a handle and everything it retains.
    pub fn close(&mut self, pdf_id: &str) -> bool {
        self.documents.remove(pdf_id).is_some()
    }

    /// What `tool` would read and write for `request`, as `authorize`
    /// will see it, without running the call: the source a handle names,
    /// an apply's stamp assets, a save's requested destination. A host
    /// whose policy runs before the call (an approval prompt) asks this.
    /// A request `call` would refuse (unknown tool, bad shape, unknown or
    /// stale handle) is refused here with the same code.
    pub fn intent_for(&self, tool: &str, request: &Value) -> Result<PdfToolIntent, PdfToolError> {
        match tool {
            "open_pdf" => {
                let request: OpenPdfRequest = parse(request)?;
                Ok(PdfToolIntent {
                    action: PdfToolAction::Open,
                    source: request.source,
                    asset_sources: Vec::new(),
                    source_revision: None,
                    destination: None,
                })
            }
            "inspect_pdf" => {
                let request: InspectPdfRequest = parse(request)?;
                Ok(self
                    .entry(&request.pdf_id, &request.revision)?
                    .intent(PdfToolAction::Inspect, None))
            }
            "apply_pdf_edits" => {
                let request: ApplyPdfEditsRequest = parse(request)?;
                let base_revision =
                    request.transaction.base_revision.as_ref().ok_or_else(|| {
                        PdfToolError::new(
                            PdfToolErrorCode::InvalidRequest,
                            "apply_pdf_edits requires transaction.base_revision",
                        )
                    })?;
                let mut intent = self
                    .entry(&request.pdf_id, base_revision)?
                    .intent(PdfToolAction::Apply, None);
                intent.asset_sources = stamp_assets(&request.transaction);
                Ok(intent)
            }
            "verify_pdf_edits" => {
                let request: VerifyPdfEditsRequest = parse(request)?;
                Ok(self
                    .entry(&request.pdf_id, &request.revision)?
                    .intent(PdfToolAction::Verify, None))
            }
            "save_pdf" => {
                let request: SavePdfRequest = parse(request)?;
                Ok(self
                    .entry(&request.pdf_id, &request.revision)?
                    .intent(PdfToolAction::Save, request.destination))
            }
            _ => Err(unknown_tool(tool)),
        }
    }

    /// Run one tool. The host records a trace of every call, successful or
    /// not, with any `password` value in the request redacted.
    pub fn call(&mut self, tool: &str, request: Value) -> Result<Value, PdfToolError> {
        let response = if serialized_size(&request)? > self.limits.max_request_bytes {
            Err(PdfToolError::new(
                PdfToolErrorCode::LimitExceeded,
                format!(
                    "The request exceeds this host's {} byte budget",
                    self.limits.max_request_bytes
                ),
            ))
        } else {
            match tool {
                "open_pdf" => parse(&request).and_then(|request| self.open(request)),
                "inspect_pdf" => parse(&request).and_then(|request| self.inspect(request)),
                "apply_pdf_edits" => parse(&request).and_then(|request| self.apply(request)),
                "verify_pdf_edits" => parse(&request).and_then(|request| self.verify(request)),
                "save_pdf" => parse(&request).and_then(|request| self.save(request)),
                _ => Err(unknown_tool(tool)),
            }
        };
        let trace = PdfToolTrace {
            contract_version: CONTRACT_VERSION,
            tool: tool.into(),
            request: redact_passwords(request),
            result: traced_result(&response),
        };
        if let Err(failure) = self.host.record_trace(&trace) {
            // A successful save is already published; keep its output
            // reference so a caller can recover instead of publishing twice.
            return match response {
                Ok(mut result) => {
                    result["audit_error"] = json!(bounded(&failure, 256));
                    result["completion_state"] = json!("audit_failed");
                    Ok(result)
                }
                Err(original) => Err(PdfToolError::new(
                    original.code,
                    format!(
                        "{}; audit persistence also failed: {}",
                        original.message,
                        bounded(&failure, 256)
                    ),
                )),
            };
        }
        response
    }

    fn retained_bytes(&self) -> usize {
        self.documents.values().fold(0, |total, entry| {
            total.saturating_add(entry.retained_bytes())
        })
    }

    /// The handle, on the requested revision, or a typed refusal.
    fn entry(&self, pdf_id: &str, revision: &PdfRevision) -> Result<&OpenPdf, PdfToolError> {
        if revision.content_hash.len() != 64
            || !revision
                .content_hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(PdfToolError::new(
                PdfToolErrorCode::InvalidRequest,
                "Invalid revision.content_hash: expected exactly 64 hexadecimal characters. \
                 Copy the complete revision object from the latest open, inspect or apply result.",
            ));
        }
        let entry = self.documents.get(pdf_id).ok_or_else(|| {
            PdfToolError::new(
                PdfToolErrorCode::InvalidRequest,
                "Unknown or closed pdf_id; open the document again",
            )
        })?;
        if entry.document().revision()? != revision {
            return Err(PdfToolError::new(
                PdfToolErrorCode::StaleRevision,
                "The revision changed; this call made no changes. Copy the revision from the latest successful apply_pdf_edits result for this same pdf_id (or its open result if unedited), then call inspect_pdf and re-read anchors before composing another edit. Do not reuse the stale revision or reopen the source, which would omit unsaved edits.",
            ));
        }
        Ok(entry)
    }

    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), PdfToolError> {
        self.host
            .authorize(intent)
            .map_err(|message| PdfToolError::new(PdfToolErrorCode::HostRefused, message))
    }

    fn check_result(&self, value: &Value) -> Result<(), PdfToolError> {
        check_result_size(self.limits.max_result_bytes, value)
    }

    fn open(&mut self, request: OpenPdfRequest) -> Result<Value, PdfToolError> {
        validate_reference(&request.source)?;
        if self.documents.len() >= self.limits.max_documents {
            return Err(PdfToolError::new(
                PdfToolErrorCode::LimitExceeded,
                "This session reached its document limit; start a new session or ask the host \
                 to close a handle",
            ));
        }
        let intent = PdfToolIntent {
            action: PdfToolAction::Open,
            source: request.source.clone(),
            asset_sources: Vec::new(),
            source_revision: None,
            destination: None,
        };
        self.authorize(&intent)?;
        let bytes = self
            .host
            .resolve_source(&request.source)
            .map_err(|message| PdfToolError::new(PdfToolErrorCode::Io, message))?;
        // A new handle retains exactly the source's bytes, so the budget is
        // checked before PDFium parses them or the password retry copies
        // them.
        if self.retained_bytes().saturating_add(bytes.len()) > self.limits.max_retained_bytes {
            return Err(PdfToolError::new(
                PdfToolErrorCode::LimitExceeded,
                format!(
                    "This {}-byte source exceeds the retained-byte budget; close a handle first",
                    bytes.len()
                ),
            ));
        }
        let hooks = Arc::new(ToolHooks {
            host: self.host.hooks(),
            assets: Mutex::new(BTreeMap::new()),
        });
        let (document, opened_with_host_password) =
            match PdfDocument::open_with_hooks(bytes.clone(), hooks.clone()) {
                Ok(document) => (document, false),
                Err(error) if error.kind == PdfErrorKind::PasswordRequired => {
                    let Some(password) = self.host.password(&request.source) else {
                        return Err(PdfToolError::new(
                            PdfToolErrorCode::PasswordRequired,
                            "This PDF is encrypted with a user password and the host has none \
                             for it. A password is never taken from tool input; the user must \
                             give it to the host.",
                        ));
                    };
                    let document = PdfDocument::open_with_password(bytes, password, hooks.clone())?;
                    (document, true)
                }
                Err(error) => return Err(error.into()),
            };
        let session = PdfEditSession::new(
            document,
            PdfSessionLimits {
                max_history: 1,
                // The server's retained-byte budget is the ceiling; its
                // admission check keeps every handle within it.
                max_retained_bytes: u64::MAX,
            },
        )?;
        let revision = session.current().revision()?.clone();
        let entry = OpenPdf {
            session,
            hooks,
            source: request.source,
            source_revision: revision.clone(),
            opened_with_host_password,
        };
        let document = entry.document();
        let core_capabilities = document.capabilities()?;
        let text_selection = core_capabilities.text_selection;
        let mut capabilities = to_value(&core_capabilities)?;
        capabilities["ocr"] = json!(self.host.advertises_ocr());
        let fields = document.form_fields()?;
        let fillable = fields.iter().filter(|field| field.fillable).count();
        let permissions = document.permissions();
        let mut fidelity_warnings = Vec::new();
        if !fields.is_empty() {
            fidelity_warnings.extend(document.form_traits().fill_warnings());
        }
        if !text_selection {
            fidelity_warnings.push(
                "No page has a text layer: text, search and content return nothing, and only \
                 the ocr query (when the host offers it) reads the pages' words."
                    .to_string(),
            );
        }
        if opened_with_host_password {
            fidelity_warnings.push(
                "Opened with the host's password: saved outputs stay encrypted under it."
                    .to_string(),
            );
        }
        let namespace = format!("{:x}", Sha256::digest(self.session_id.as_bytes()));
        let pdf_id = format!("pdf-{}-{}", &namespace[..24], self.next_id);
        let next_id = self.next_id.checked_add(1).ok_or_else(|| {
            PdfToolError::new(
                PdfToolErrorCode::LimitExceeded,
                "Document handle space exhausted",
            )
        })?;
        let response = json!({
            "contract_version": CONTRACT_VERSION,
            "pdf_id": pdf_id,
            "revision": revision,
            "page_count": document.page_count(),
            "capabilities": capabilities,
            "limits": {"tool": self.limits, "core": PdfLimits::CURRENT},
            "security": {
                "encrypted": permissions.is_none_or(|permissions| permissions.encrypted),
                "permissions": permissions,
                "opened_with_host_password": opened_with_host_password,
            },
            "form_state": {"field_count": fields.len(), "fillable_count": fillable},
            "fidelity_warnings": fidelity_warnings,
            "complete": true,
            "truncated": false,
            "next_cursor": null,
            "warnings": [],
        });
        self.check_result(&response)?;
        self.next_id = next_id;
        self.documents.insert(pdf_id, entry);
        Ok(response)
    }

    fn inspect(&mut self, request: InspectPdfRequest) -> Result<Value, PdfToolError> {
        let intent = self
            .entry(&request.pdf_id, &request.revision)?
            .intent(PdfToolAction::Inspect, None);
        self.authorize(&intent)?;
        let offset = match &request.cursor {
            None => 0,
            Some(cursor) => {
                let offset = cursor
                    .split(':')
                    .nth(1)
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or_else(|| {
                        PdfToolError::new(
                            PdfToolErrorCode::InvalidRequest,
                            "Invalid inspection cursor; start this query without a cursor",
                        )
                    })?;
                if cursor != &inspection_cursor(&request, offset)? {
                    return Err(PdfToolError::new(
                        PdfToolErrorCode::InvalidRequest,
                        "Inspection cursor belongs to a different handle, revision or query; \
                         start this query without a cursor",
                    ));
                }
                offset
            }
        };
        if let PdfQuery::Render { page, width_px } = request.query {
            return self.render(&request, page, width_px);
        }
        let ocr = match &request.query {
            PdfQuery::Ocr { pages } => Some(self.ocr(&request, pages)?),
            _ => None,
        };
        let entry = self.entry(&request.pdf_id, &request.revision)?;
        let listing = match ocr {
            Some((records, warning)) => Listing::of_values(records, false, vec![warning]),
            None => listing(entry, &request.query)?,
        };
        if offset > listing.total {
            return Err(PdfToolError::new(
                PdfToolErrorCode::InvalidRequest,
                "Inspection cursor is outside this result set",
            ));
        }
        let record_budget = self.limits.max_result_bytes.saturating_sub(4096);
        let mut items = Vec::new();
        let mut bytes = 0usize;
        for record in (listing.records)(offset)
            .take(request.limit.clamp(1, MAX_INSPECT_LIMIT))
            .take(listing.total - offset)
        {
            let record = record?;
            let size = serialized_size(&record)?;
            if bytes.saturating_add(size) > record_budget {
                if items.is_empty() {
                    return Err(PdfToolError::new(
                        PdfToolErrorCode::LimitExceeded,
                        "A single record exceeds the result byte budget; use a narrower query",
                    ));
                }
                break;
            }
            bytes += size;
            items.push(record);
        }
        let next = offset + items.len();
        let next_cursor = (next < listing.total)
            .then(|| inspection_cursor(&request, next))
            .transpose()?;
        let result = json!({
            "contract_version": CONTRACT_VERSION,
            "pdf_id": request.pdf_id,
            "revision": request.revision,
            "items": items,
            "total": listing.total,
            "complete": next == listing.total,
            "truncated": listing.truncated,
            "next_cursor": next_cursor,
            "warnings": listing.warnings,
        });
        self.check_result(&result)?;
        Ok(result)
    }

    /// One page as base64 PNG, the budget checked on the PNG itself.
    fn render(
        &self,
        request: &InspectPdfRequest,
        page: u32,
        width_px: u32,
    ) -> Result<Value, PdfToolError> {
        let document = self.entry(&request.pdf_id, &request.revision)?.document();
        let page = page_in_range(document, page)?;
        let widest = self
            .limits
            .max_render_width_px
            .min(PdfLimits::CURRENT.max_render_width_px);
        let png = document.render_page(page, width_px.min(widest))?;
        if png.len() > self.limits.max_render_bytes {
            return Err(PdfToolError::new(
                PdfToolErrorCode::LimitExceeded,
                format!(
                    "The page renders to {} PNG bytes, over this host's {}; ask for a narrower \
                     width_px",
                    png.len(),
                    self.limits.max_render_bytes
                ),
            ));
        }
        let (width, height) = png_size(&png)?;
        let mut warnings = Vec::new();
        if width != width_px {
            warnings.push(format!(
                "Rendered {width} px wide, not the {width_px} asked: renders are clamped to \
                 {}..={widest} px.",
                PdfLimits::CURRENT.min_render_width_px
            ));
        }
        Ok(json!({
            "contract_version": CONTRACT_VERSION,
            "pdf_id": request.pdf_id,
            "revision": request.revision,
            "page": page,
            "image": {
                "media_type": "image/png",
                "width_px": width,
                "height_px": height,
                "data_base64": base64::engine::general_purpose::STANDARD.encode(&png),
            },
            "complete": true,
            "truncated": false,
            "next_cursor": null,
            "warnings": warnings,
        }))
    }

    /// The host's OCR of `pages`, one record per page, and the warning
    /// that names the engine.
    fn ocr(
        &mut self,
        request: &InspectPdfRequest,
        pages: &[u32],
    ) -> Result<(Vec<Value>, String), PdfToolError> {
        if !self.host.advertises_ocr() {
            return Err(PdfToolError::new(
                PdfToolErrorCode::Unsupported,
                "This host offers no OCR (capabilities.ocr is false); only the text layer can \
                 be read",
            ));
        }
        let document = self.entry(&request.pdf_id, &request.revision)?.document();
        if pages.is_empty() || pages.len() > MAX_INSPECT_LIMIT {
            return Err(PdfToolError::new(
                PdfToolErrorCode::InvalidRequest,
                format!("ocr takes 1 to {MAX_INSPECT_LIMIT} pages"),
            ));
        }
        let wanted: BTreeSet<u32> = pages.iter().copied().collect();
        for page in &wanted {
            page_in_range(document, *page)?;
        }
        let wanted: Vec<u32> = wanted.into_iter().collect();
        let bytes = document.bytes()?.into_owned();
        let text = self
            .host
            .ocr(&bytes, &wanted)
            .map_err(|message| PdfToolError::new(PdfToolErrorCode::Io, message))?;
        let returned: Vec<u32> = text.pages.iter().map(|page| page.page).collect();
        if returned != wanted {
            return Err(PdfToolError::new(
                PdfToolErrorCode::Io,
                format!("The host's OCR returned pages {returned:?}, not the {wanted:?} asked"),
            ));
        }
        let warning = format!(
            "Text recognized by the host's OCR ({}) from the rendered pages, not read from the \
             text layer: it may contain recognition errors and carries no character boxes.",
            text.engine
        );
        let records = text
            .pages
            .into_iter()
            .map(|page| to_value(&page))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((records, warning))
    }

    fn apply(&mut self, request: ApplyPdfEditsRequest) -> Result<Value, PdfToolError> {
        let transaction = request.transaction;
        if transaction.edits.len() > self.limits.max_operations {
            return Err(PdfToolError::new(
                PdfToolErrorCode::LimitExceeded,
                format!(
                    "The transaction has {} edits; this host applies at most {}",
                    transaction.edits.len(),
                    self.limits.max_operations
                ),
            ));
        }
        let base_revision = transaction.base_revision.clone().ok_or_else(|| {
            PdfToolError::new(
                PdfToolErrorCode::InvalidRequest,
                "apply_pdf_edits requires transaction.base_revision",
            )
        })?;
        let asset_sources = stamp_assets(&transaction);
        for asset in &asset_sources {
            validate_reference(asset)?;
        }
        let mut intent = self
            .entry(&request.pdf_id, &base_revision)?
            .intent(PdfToolAction::Apply, None);
        intent.asset_sources = asset_sources;
        self.authorize(&intent)?;
        let max_image_bytes = PdfLimits::CURRENT.max_image_bytes;
        let mut assets = BTreeMap::new();
        for reference in &intent.asset_sources {
            let bytes = self
                .host
                .resolve_asset(reference, max_image_bytes)
                .map_err(|message| PdfToolError::new(PdfToolErrorCode::Io, message))?;
            if bytes.len() > max_image_bytes {
                return Err(PdfToolError::new(
                    PdfToolErrorCode::LimitExceeded,
                    format!(
                        "The host resolved {reference:?} to {} bytes, over the {max_image_bytes} \
                         an image stamp may have",
                        bytes.len()
                    ),
                ));
            }
            assets.insert(reference.clone(), Arc::<[u8]>::from(bytes));
        }
        let new_assets: usize = assets.values().map(|bytes| bytes.len()).sum();
        let max_retained = self.limits.max_retained_bytes;
        let max_result = self.limits.max_result_bytes;
        let others = self.retained_bytes().saturating_sub(
            self.documents
                .get(&request.pdf_id)
                .map_or(0, OpenPdf::retained_bytes),
        );
        let pdf_id = request.pdf_id;
        let entry = self
            .documents
            .get_mut(&pdf_id)
            .expect("the handle was just looked up");
        let current_bytes = entry.document().bytes()?.len();
        let previous_assets = entry.hooks.stage(assets);
        let response = |receipt: &glasspdf_core::PdfEditReceipt| {
            let mut warnings = Vec::new();
            if receipt.verification.status == PdfVerificationStatus::Incomplete {
                warnings.push(
                    "Committed, but some of the edit's checks could not run \
                     (receipt.verification): read it before saving; save_pdf publishes it as \
                     incomplete."
                        .to_string(),
                );
            }
            json!({
                "contract_version": CONTRACT_VERSION,
                "pdf_id": pdf_id,
                "revision": receipt.output_revision,
                "receipt": receipt,
                "complete": true,
                "truncated": false,
                "next_cursor": null,
                "completion_state": "edited_not_saved",
                "warnings": warnings,
            })
        };
        // Refusals are decided inside the session's admission, before it
        // commits, so none leaves a trace; the admission's own error is a
        // stand-in for the tool error kept here.
        let mut refusal = None;
        let applied = entry.session.apply_if(&transaction, |output, receipt| {
            let admitted = (|| {
                if receipt.verification.status == PdfVerificationStatus::Failed {
                    return Err(PdfToolError::new(
                        PdfToolErrorCode::VerificationFailed,
                        format!(
                            "The edit's own checks failed, so nothing was committed: {}{}",
                            bounded(
                                &serde_json::to_string(&receipt.verification).map_err(internal)?,
                                2048
                            ),
                            failed_field_reasons(&receipt.verification)
                        ),
                    ));
                }
                // Exact post-commit bytes: the session keeps the current
                // revision as the replay base and the output as current,
                // and drops the revision before; the staged assets replace
                // the previous ones.
                let projected = others
                    .saturating_add(current_bytes)
                    .saturating_add(output.bytes()?.len())
                    .saturating_add(new_assets);
                if projected > max_retained {
                    return Err(PdfToolError::new(
                        PdfToolErrorCode::LimitExceeded,
                        "The edited document exceeds the retained-byte budget; close a handle \
                         first",
                    ));
                }
                check_result_size(max_result, &response(receipt))
            })();
            admitted.map_err(|failure| {
                refusal = Some(failure);
                PdfError::new(PdfErrorKind::InvalidRequest, "refused by the tool server")
            })
        });
        match applied {
            Ok((receipt, _)) => Ok(response(receipt)),
            Err(error) => {
                entry.hooks.stage(previous_assets);
                Err(refusal.unwrap_or_else(|| error.into()))
            }
        }
    }

    fn verify(&mut self, request: VerifyPdfEditsRequest) -> Result<Value, PdfToolError> {
        let intent = self
            .entry(&request.pdf_id, &request.revision)?
            .intent(PdfToolAction::Verify, None);
        self.authorize(&intent)?;
        let entry = self.entry(&request.pdf_id, &request.revision)?;
        let rederived = Rederived::of(entry)?;
        let mut result = json!({
            "contract_version": CONTRACT_VERSION,
            "pdf_id": request.pdf_id,
            "revision": request.revision,
            "status": rederived.state(),
            "verification": null,
            "complete": true,
            "truncated": false,
            "next_cursor": null,
            "warnings": rederived.warnings(),
        });
        if let Rederived::Report(mut report) = rederived {
            // A long list of differences is cut to fit, and says so.
            let budget = self.limits.max_result_bytes.saturating_sub(4096);
            let differences = std::mem::take(&mut report.differences);
            result["verification"] = to_value(&report)?;
            let mut used = serialized_size(&result)?;
            let mut kept = Vec::new();
            for difference in &differences {
                let size = serialized_size(difference)?.saturating_add(1);
                if used.saturating_add(size) > budget {
                    break;
                }
                used += size;
                kept.push(difference.clone());
            }
            if kept.len() < differences.len() {
                result["truncated"] = json!(true);
                result["warnings"]
                    .as_array_mut()
                    .expect("warnings is an array")
                    .push(json!(format!(
                        "{} of {} differences are listed; the rest did not fit the result budget.",
                        kept.len(),
                        differences.len()
                    )));
            }
            result["verification"]["differences"] = json!(kept);
        }
        self.check_result(&result)?;
        Ok(result)
    }

    fn save(&mut self, request: SavePdfRequest) -> Result<Value, PdfToolError> {
        if let Some(destination) = &request.destination {
            validate_reference(destination)?;
        }
        let intent = self
            .entry(&request.pdf_id, &request.revision)?
            .intent(PdfToolAction::Save, request.destination.clone());
        self.authorize(&intent)?;
        let entry = self.entry(&request.pdf_id, &request.revision)?;
        // Re-derive before publishing: the published state comes from a
        // replay on the kept base, never from the receipt's own say-so.
        let rederived = Rederived::of(entry)?;
        if let Rederived::Report(report) = &rederived {
            if report.status == PdfVerificationStatus::Failed {
                return Err(PdfToolError::new(
                    PdfToolErrorCode::VerificationFailed,
                    format!(
                        "Re-verification failed, so nothing was published: {}",
                        bounded(&report.differences.join("; "), 2048)
                    ),
                ));
            }
        }
        let preservation = entry
            .session
            .current_receipt()
            .map(|receipt| &receipt.preservation);
        let mut result = json!({
            "contract_version": CONTRACT_VERSION,
            "pdf_id": request.pdf_id,
            "revision": request.revision,
            "output": {"reference": "r".repeat(MAX_REFERENCE_BYTES), "revision": request.revision},
            "content_hash": request.revision.content_hash,
            "completion": rederived.state(),
            "preservation": preservation,
            "complete": true,
            "truncated": false,
            "next_cursor": null,
            "completion_state": "saved",
            "warnings": rederived.warnings(),
        });
        // Checked with room for the longest output reference, before the
        // host publishes anything.
        self.check_result(&result)?;
        let bytes = entry.document().bytes()?.into_owned();
        let output = self
            .host
            .write_output(&intent, &bytes)
            .map_err(|message| PdfToolError::new(PdfToolErrorCode::Io, message))?;
        // The host has published: an error from here on names the
        // publication, so a caller checks it instead of publishing twice.
        let published = |code, problem: &str| {
            let shown = bounded(&output.reference, 256);
            let cut = if shown.len() < output.reference.len() {
                " (cut at 256 bytes)"
            } else {
                ""
            };
            PdfToolError::new(
                code,
                format!(
                    "The host published this revision as {shown:?}{cut}, but {problem}. The \
                     output exists: check it before saving again."
                ),
            )
        };
        if output.revision != request.revision {
            return Err(published(
                PdfToolErrorCode::VerificationFailed,
                "reported a different content revision for it",
            ));
        }
        if serialized_size(&output.reference)? > MAX_REFERENCE_BYTES {
            return Err(published(
                PdfToolErrorCode::LimitExceeded,
                &format!(
                    "its reference is over the {MAX_REFERENCE_BYTES} JSON-encoded bytes a result \
                     carries"
                ),
            ));
        }
        result["output"] = to_value(&output)?;
        Ok(result)
    }
}

/// One query's records, produced from `offset` on. Text over every page is
/// read page by page as the page of results needs it; every other read
/// comes back whole from the core.
type Records<'a> = Box<dyn Iterator<Item = Result<Value, PdfToolError>> + 'a>;

struct Listing<'a> {
    total: usize,
    records: Box<dyn FnOnce(usize) -> Records<'a> + 'a>,
    /// The read stopped at a core cap, so records past it were never read.
    truncated: bool,
    warnings: Vec<String>,
}

impl<'a> Listing<'a> {
    fn of_values(values: Vec<Value>, truncated: bool, warnings: Vec<String>) -> Self {
        Self {
            total: values.len(),
            records: Box::new(move |offset| Box::new(values.into_iter().skip(offset).map(Ok))),
            truncated,
            warnings,
        }
    }

    fn of<T: Serialize>(
        items: &[T],
        truncated: bool,
        warnings: Vec<String>,
    ) -> Result<Self, PdfToolError> {
        let values = items.iter().map(to_value).collect::<Result<Vec<_>, _>>()?;
        Ok(Self::of_values(values, truncated, warnings))
    }
}

fn listing<'a>(entry: &'a OpenPdf, query: &PdfQuery) -> Result<Listing<'a>, PdfToolError> {
    let document = entry.document();
    match query {
        PdfQuery::Describe {} => Listing::of(&document.pages()?, false, Vec::new()),
        PdfQuery::Text { page: Some(page) } => {
            let page = page_in_range(document, *page)?;
            let text = document.text_layer(page)?.text;
            Ok(Listing::of_values(
                vec![json!({"page": page, "text": text})],
                false,
                Vec::new(),
            ))
        }
        PdfQuery::Text { page: None } => Ok(Listing {
            total: document.page_count(),
            records: Box::new(move |offset| {
                Box::new((offset + 1..=document.page_count()).map(move |page| {
                    let text = document.text_layer(page)?.text;
                    Ok(json!({"page": page, "text": text}))
                }))
            }),
            truncated: false,
            warnings: Vec::new(),
        }),
        PdfQuery::Search { query } => {
            if query.trim().is_empty() {
                return Err(PdfToolError::new(
                    PdfToolErrorCode::InvalidRequest,
                    "Search text cannot be empty",
                ));
            }
            let cap = PdfLimits::CURRENT.max_search_results;
            let hits = document.search(query, cap)?;
            let capped = hits.len() >= cap;
            let warnings = if capped {
                vec![format!(
                    "Search stops at {cap} hits; more may exist. Search a narrower phrase."
                )]
            } else {
                Vec::new()
            };
            Listing::of(&hits, capped, warnings)
        }
        PdfQuery::Render { .. } | PdfQuery::Ocr { .. } => {
            unreachable!("render and ocr are served before a listing")
        }
        PdfQuery::Content { page } => {
            let page = page_in_range(document, *page)?;
            Listing::of(&document.page_content(page)?.text_spans, false, Vec::new())
        }
        PdfQuery::Links { page } => {
            let page = page_in_range(document, *page)?;
            Listing::of(&document.page_content(page)?.links, false, Vec::new())
        }
        PdfQuery::Forms {} => {
            let fields = document.form_fields()?;
            let warnings = if fields.is_empty() {
                Vec::new()
            } else {
                document.form_traits().fill_warnings()
            };
            Listing::of(&fields, false, warnings)
        }
        PdfQuery::Annotations { page } => {
            if let Some(page) = page {
                page_in_range(document, *page)?;
            }
            let annotations: Vec<_> = document
                .annotations()?
                .into_iter()
                .filter(|annotation| page.is_none_or(|page| annotation.page == page))
                .collect();
            Listing::of(&annotations, false, Vec::new())
        }
        PdfQuery::Structure { page } => {
            let page = page_in_range(document, *page)?;
            let structure = document.structure(page, MAX_READ_RECORDS)?;
            let warnings = if structure.tagged {
                Vec::new()
            } else {
                vec!["This PDF is not tagged: it has no structure elements to read.".to_string()]
            };
            Listing::of(&structure.elements, structure.truncated, warnings)
        }
        PdfQuery::Outline {} => {
            let outline = document.outline(MAX_READ_RECORDS);
            Listing::of(&outline.items, outline.truncated, Vec::new())
        }
        PdfQuery::Metadata {} => Listing::of(&[document.metadata()], false, Vec::new()),
        PdfQuery::Security {} => {
            let permissions = document.permissions();
            let security = json!({
                "encrypted": permissions.is_none_or(|permissions| permissions.encrypted),
                "permissions": permissions,
                "opened_with_host_password": entry.opened_with_host_password,
                "form_traits": document.form_traits(),
            });
            let warnings = if permissions.is_none() {
                vec![
                    "This PDF's permissions cannot be read (an encryption revision GlassPDF does \
                     not read), so every write refuses."
                        .to_string(),
                ]
            } else {
                Vec::new()
            };
            Ok(Listing::of_values(vec![security], false, warnings))
        }
        PdfQuery::Fonts {} => {
            let census = document.fonts(document.page_count())?;
            Listing::of(&census.fonts, census.truncated, Vec::new())
        }
        PdfQuery::Tables {} => Listing::of(&document.table_candidates()?, false, Vec::new()),
        PdfQuery::Images { page } => {
            let page = page_in_range(document, *page)?;
            Listing::of(&document.images(page)?, false, Vec::new())
        }
    }
}

/// `page` as the core's 1-based index, or a refusal naming the range.
fn page_in_range(document: &PdfDocument, page: u32) -> Result<usize, PdfToolError> {
    let count = document.page_count();
    match usize::try_from(page) {
        Ok(page) if (1..=count).contains(&page) => Ok(page),
        _ => Err(PdfToolError::new(
            PdfToolErrorCode::InvalidRequest,
            format!("Page {page} is outside this PDF's pages 1..={count}"),
        )),
    }
}

/// A PNG's width and height, from its IHDR chunk.
fn png_size(png: &[u8]) -> Result<(u32, u32), PdfToolError> {
    match png.get(16..24) {
        Some(ihdr) if png.starts_with(b"\x89PNG\r\n\x1a\n") => Ok((
            u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]),
            u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]),
        )),
        _ => Err(PdfToolError::new(
            PdfToolErrorCode::Backend,
            "The core's page render is not a PNG",
        )),
    }
}

/// A call's outcome as a trace records it: the result, or `{"error":
/// {"code", "message"}}`.
fn traced_result(response: &Result<Value, PdfToolError>) -> Value {
    match response {
        Ok(value) => value.clone(),
        Err(failure) => json!({ "error": failure }),
    }
}

/// Every value whose key names a password, at any depth, replaced: the
/// request a trace records never carries one, even one a caller sent.
fn redact_passwords(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let lower = key.to_ascii_lowercase();
                    if lower.contains("password") || lower.contains("passphrase") {
                        (key, json!("[redacted]"))
                    } else {
                        (key, redact_passwords(value))
                    }
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.into_iter().map(redact_passwords).collect()),
        other => other,
    }
}

fn check_result_size(max_result_bytes: usize, value: &Value) -> Result<(), PdfToolError> {
    // Room for the bounded audit-failure annotation after a mutation.
    if serialized_size(value)? > max_result_bytes.saturating_sub(2048) {
        return Err(PdfToolError::new(
            PdfToolErrorCode::LimitExceeded,
            "The result exceeds this host's byte budget; use a smaller transaction or a \
             narrower query",
        ));
    }
    Ok(())
}

/// Count encoded bytes without building the encoding.
fn serialized_size(value: &impl Serialize) -> Result<usize, PdfToolError> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).map_err(internal)?;
    Ok(counter.0)
}

fn inspection_cursor(request: &InspectPdfRequest, offset: usize) -> Result<String, PdfToolError> {
    let context = serde_json::to_vec(&(&request.pdf_id, &request.revision, &request.query, offset))
        .map_err(internal)?;
    Ok(format!("v1:{offset}:{:x}", Sha256::digest(context)))
}

fn unknown_tool(tool: &str) -> PdfToolError {
    PdfToolError::new(
        PdfToolErrorCode::InvalidRequest,
        format!("Unknown GlassPDF tool {tool:?}; the tools are {TOOL_NAMES:?}"),
    )
}

/// The distinct image references a transaction's `stamp_image` edits name,
/// sorted: the assets its host authorizes before any is resolved.
fn stamp_assets(transaction: &PdfTransaction) -> Vec<String> {
    transaction
        .edits
        .iter()
        .filter_map(|edit| match edit {
            PdfOperation::StampImage(stamp) => Some(stamp.asset.clone()),
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn validate_reference(reference: &str) -> Result<(), PdfToolError> {
    if serialized_size(&reference)? > MAX_REFERENCE_BYTES {
        return Err(PdfToolError::new(
            PdfToolErrorCode::LimitExceeded,
            format!(
                "Source, asset and destination references must fit {MAX_REFERENCE_BYTES} \
                 JSON-encoded bytes"
            ),
        ));
    }
    Ok(())
}

/// What each failing form-field list means, one line per non-empty list,
/// so a caller can tell a value that is stored but not drawn from one that
/// did not take. Other kinds get no line.
fn failed_field_reasons(summary: &PdfVerificationSummary) -> String {
    let mut reasons = String::new();
    if !summary.fields_not_visible.is_empty() {
        reasons.push_str(
            "\nfields_not_visible: each field's value is stored unless the field is also in \
             fields_not_set, but PDFium's render of the saved page does not show the request \
             (no ink for a written value, or ink left after a clear or untick); the widget may \
             be hidden or keep an old appearance, so resending the same values fails the same \
             way.",
        );
    }
    if !summary.fields_not_set.is_empty() {
        reasons.push_str(
            "\nfields_not_set: each field reads back a different value from the saved file \
             than the one sent; check the value's type, the field's options and its length.",
        );
    }
    reasons
}

fn bounded(message: &str, bytes: usize) -> &str {
    let mut end = message.len().min(bytes);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    &message[..end]
}

fn to_value(value: &impl Serialize) -> Result<Value, PdfToolError> {
    serde_json::to_value(value).map_err(internal)
}

fn internal(error: serde_json::Error) -> PdfToolError {
    PdfToolError::new(PdfToolErrorCode::Backend, error.to_string())
}

fn parse<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, PdfToolError> {
    T::deserialize(value)
        .map_err(|error| PdfToolError::new(PdfToolErrorCode::InvalidRequest, error.to_string()))
}

/// The five tools' names, descriptions, input schemas (generated from the
/// request types, the core's edit enum included, so a new op or query
/// cannot be missing from what a model is shown) and output schemas (what
/// every result of the tool carries).
pub fn tool_catalog() -> Value {
    let core = PdfLimits::CURRENT;
    let tool = PdfToolLimits::default();
    json!([
        {"name": "open_pdf", "description": "Open a host-resolved PDF. Returns a revision-bound handle: copy its pdf_id and revision into later calls. Reports capabilities (ocr among them), the tool and core limits, security, form state and fidelity warnings. Never send a password: the host supplies one for an encrypted file.", "inputSchema": schema_for!(OpenPdfRequest), "outputSchema": open_output_schema()},
        {"name": "inspect_pdf", "description": format!("Read one exact revision: describe, text, search, render, content, links, forms, annotations, structure, outline, metadata, security, fonts, tables, images or ocr. Follow next_cursor until complete; truncated means a core cap stopped the read. render returns a base64 PNG at most {} px wide; ocr needs capabilities.ocr.", tool.max_render_width_px.min(core.max_render_width_px)), "inputSchema": schema_for!(InspectPdfRequest), "outputSchema": inspect_output_schema()},
        {"name": "apply_pdf_edits", "description": format!("Apply one typed transaction guarded by transaction.base_revision (required), at most {} edits. Each edit is verified on the saved output; an edit whose checks fail is not committed. stamp_image names a host image reference (PNG or JPEG, at most {} MiB), never bytes. Does not publish a file: read the receipt, then save.", tool.max_operations.min(core.max_transaction_edits), core.max_image_bytes / MIB), "inputSchema": apply_input_schema(), "outputSchema": apply_output_schema()},
        {"name": "verify_pdf_edits", "description": "Replay the last transaction on the revision before it and re-check this revision's bytes: status is verified, incomplete (a check could not run), failed or unedited.", "inputSchema": schema_for!(VerifyPdfEditsRequest), "outputSchema": verify_output_schema()},
        {"name": "save_pdf", "description": "Re-verify, then publish this revision through the host's destination policy and audit. A failed re-verification publishes nothing; an incomplete one publishes with completion incomplete.", "inputSchema": schema_for!(SavePdfRequest), "outputSchema": save_output_schema()}
    ])
}

/// An output schema: the envelope every result carries, plus `own`
/// properties, of which `own_required` are always present. It uses `type`,
/// `required`, `properties`, `items` and `enum` only (inspect's adds
/// `anyOf`). It pins keys and their types, not every nested field, and
/// allows keys it does not name. A result whose audit
/// record failed also carries `audit_error` and `completion_state`
/// `audit_failed`, so `completion_states` lists what else that key can say.
fn output_schema(own: Value, own_required: &[&str], completion_states: &[&str]) -> Value {
    let mut properties = json!({
        "contract_version": {"type": "integer", "enum": [CONTRACT_VERSION]},
        "pdf_id": {"type": "string"},
        "revision": {
            "type": "object",
            "required": ["byte_size", "content_hash"],
            "properties": {"byte_size": {"type": "integer"}, "content_hash": {"type": "string"}},
        },
        "complete": {"type": "boolean"},
        "truncated": {"type": "boolean"},
        "next_cursor": {"type": ["string", "null"]},
        "warnings": {"type": "array", "items": {"type": "string"}},
        "audit_error": {"type": "string"},
        "completion_state": {"type": "string", "enum": completion_states.iter().chain(["audit_failed"].iter()).collect::<Vec<_>>()},
    });
    let mut required = vec![
        "contract_version",
        "pdf_id",
        "revision",
        "complete",
        "truncated",
        "next_cursor",
        "warnings",
    ];
    required.extend_from_slice(own_required);
    let properties_map = properties
        .as_object_mut()
        .expect("the envelope's properties are an object");
    for (key, schema) in own.as_object().expect("own properties are an object") {
        properties_map.insert(key.clone(), schema.clone());
    }
    json!({"type": "object", "required": required, "properties": properties})
}

fn open_output_schema() -> Value {
    output_schema(
        json!({
            "page_count": {"type": "integer"},
            "capabilities": {"type": "object", "required": ["ocr"], "properties": {"ocr": {"type": "boolean"}}},
            "limits": {"type": "object", "required": ["tool", "core"]},
            "security": {
                "type": "object",
                "required": ["encrypted", "permissions", "opened_with_host_password"],
                "properties": {"encrypted": {"type": "boolean"}, "permissions": {"type": ["object", "null"]}, "opened_with_host_password": {"type": "boolean"}},
            },
            "form_state": {
                "type": "object",
                "required": ["field_count", "fillable_count"],
                "properties": {"field_count": {"type": "integer"}, "fillable_count": {"type": "integer"}},
            },
            "fidelity_warnings": {"type": "array", "items": {"type": "string"}},
        }),
        &[
            "page_count",
            "capabilities",
            "limits",
            "security",
            "form_state",
            "fidelity_warnings",
        ],
        &[],
    )
}

/// A listing carries `items` and `total`; a render carries `page` and
/// `image` instead. Every result is one of the two.
fn inspect_output_schema() -> Value {
    let mut schema = output_schema(
        json!({
            "items": {"type": "array"},
            "total": {"type": "integer"},
            "page": {"type": "integer"},
            "image": {
                "type": "object",
                "required": ["media_type", "width_px", "height_px", "data_base64"],
                "properties": {"media_type": {"type": "string", "enum": ["image/png"]}, "width_px": {"type": "integer"}, "height_px": {"type": "integer"}, "data_base64": {"type": "string"}},
            },
        }),
        &[],
        &[],
    );
    schema["anyOf"] = json!([{"required": ["items", "total"]}, {"required": ["page", "image"]}]);
    schema
}

fn apply_output_schema() -> Value {
    output_schema(
        json!({"receipt": {"type": "object", "required": ["base_revision", "output_revision", "steps", "verification", "preservation"]}}),
        &["receipt", "completion_state"],
        &["edited_not_saved"],
    )
}

fn verify_output_schema() -> Value {
    output_schema(
        json!({
            "status": {"type": "string", "enum": ["verified", "incomplete", "failed", "unedited"]},
            "verification": {"type": ["object", "null"]},
        }),
        &["status", "verification"],
        &[],
    )
}

/// `completion` is never `failed`: a failed re-verification publishes
/// nothing and is an error.
fn save_output_schema() -> Value {
    output_schema(
        json!({
            "output": {
                "type": "object",
                "required": ["reference", "revision"],
                "properties": {"reference": {"type": "string"}, "revision": {"type": "object", "required": ["byte_size", "content_hash"]}},
            },
            "content_hash": {"type": "string"},
            "completion": {"type": "string", "enum": ["verified", "incomplete", "unedited"]},
            "preservation": {"type": ["object", "null"]},
        }),
        &[
            "output",
            "content_hash",
            "completion",
            "preservation",
            "completion_state",
        ],
        &["saved"],
    )
}

/// `apply_pdf_edits`' input schema: the core's transaction, which leaves
/// `base_revision` optional for library callers, with it required and
/// never null, as `apply` refuses a transaction without it.
fn apply_input_schema() -> Value {
    let mut schema = json!(schema_for!(ApplyPdfEditsRequest));
    let transaction = schema
        .pointer_mut("/definitions/PdfTransaction")
        .expect("the transaction schema is a definition");
    transaction["properties"]["base_revision"] = json!({
        "$ref": "#/definitions/PdfRevision",
        "description": "The revision the edits were composed against: copy it from the latest \
                        open, inspect or apply result. Any other revision is refused as stale.",
    });
    transaction["required"]
        .as_array_mut()
        .expect("the transaction schema lists its required fields")
        .insert(0, json!("base_revision"));
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    use glasspdf_core::testing::{
        representative_document, representative_edit, representative_png, REPRESENTATIVE_ASSET,
    };
    use glasspdf_core::{OverlayAlign, OverlayOp, OverlayText, PdfOperationKind};

    /// Serves the representative document and its stamp asset; publishes
    /// into memory.
    #[derive(Default)]
    struct StubHost {
        published: Vec<Vec<u8>>,
        authorized: Vec<PdfToolIntent>,
    }

    impl PdfToolHost for StubHost {
        fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String> {
            self.authorized.push(intent.clone());
            Ok(())
        }
        fn resolve_source(&mut self, _reference: &str) -> Result<Vec<u8>, String> {
            Ok(representative_document())
        }
        fn resolve_asset(
            &mut self,
            _reference: &str,
            _max_bytes: usize,
        ) -> Result<Vec<u8>, String> {
            Ok(representative_png())
        }
        fn write_output(
            &mut self,
            _intent: &PdfToolIntent,
            bytes: &[u8],
        ) -> Result<PdfOutputRef, String> {
            self.published.push(bytes.to_vec());
            Ok(PdfOutputRef {
                reference: "memory://out".into(),
                revision: PdfRevision::of(bytes),
            })
        }
        fn record_trace(&mut self, _trace: &PdfToolTrace) -> Result<(), String> {
            Ok(())
        }
    }

    /// A server with one open document, or `None` (Skipping) without PDFium.
    fn opened() -> Option<(PdfToolServer<StubHost>, String, Value)> {
        let mut server = PdfToolServer::with_session_id(
            StubHost::default(),
            PdfToolLimits::default(),
            "unit".into(),
        );
        match server.call("open_pdf", json!({"source": "memory://form.pdf"})) {
            Ok(opened) => {
                let pdf_id = opened["pdf_id"].as_str().unwrap().to_string();
                Some((server, pdf_id, opened["revision"].clone()))
            }
            Err(error) if error.code == PdfToolErrorCode::BackendUnavailable => {
                eprintln!("Skipping glasspdf-agent unit test: {error}");
                None
            }
            Err(error) => panic!("open failed: {error:?}"),
        }
    }

    fn apply(
        server: &mut PdfToolServer<StubHost>,
        pdf_id: &str,
        revision: &Value,
        kind: PdfOperationKind,
    ) -> Result<Value, PdfToolError> {
        server.call(
            "apply_pdf_edits",
            json!({"pdf_id": pdf_id, "transaction": {"base_revision": revision, "edits": [representative_edit(kind)]}}),
        )
    }

    /// The handle's revision, kept revisions and staged asset bytes.
    fn snapshot(
        server: &PdfToolServer<StubHost>,
        pdf_id: &str,
    ) -> (PdfRevision, Vec<PdfRevision>, usize) {
        let entry = &server.documents[pdf_id];
        (
            entry.document().revision().unwrap().clone(),
            entry.session.history(),
            entry.hooks.staged_bytes(),
        )
    }

    /// A host asks `intent_for` before a call (its approval prompt), so
    /// the intent it gets must be the one `authorize` then sees: the
    /// handle's source, an apply's stamp assets, a save's destination.
    #[test]
    fn intent_for_is_what_authorize_sees() {
        let Some((mut server, pdf_id, revision)) = opened() else {
            return;
        };
        let stamp = representative_edit(PdfOperationKind::StampImage);
        let calls = [
            ("open_pdf", json!({"source": "memory://form.pdf"})),
            (
                "inspect_pdf",
                json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "describe"}}),
            ),
            (
                "apply_pdf_edits",
                json!({"pdf_id": pdf_id, "transaction": {"base_revision": revision, "edits": [stamp]}}),
            ),
        ];
        for (tool, request) in calls {
            let predicted = server.intent_for(tool, &request).unwrap();
            let before = server.host().authorized.len();
            server.call(tool, request).unwrap();
            assert_eq!(server.host().authorized[before], predicted, "{tool}");
        }
        let applied = server.host().authorized.last().unwrap().clone();
        assert_eq!(applied.asset_sources, [REPRESENTATIVE_ASSET]);
        assert_eq!(applied.source, "memory://form.pdf");
        let current = server.documents[&pdf_id]
            .document()
            .revision()
            .unwrap()
            .clone();
        for (tool, request) in [
            (
                "verify_pdf_edits",
                json!({"pdf_id": pdf_id, "revision": current}),
            ),
            (
                "save_pdf",
                json!({"pdf_id": pdf_id, "revision": current, "destination": "memory://saved.pdf"}),
            ),
        ] {
            let predicted = server.intent_for(tool, &request).unwrap();
            let before = server.host().authorized.len();
            server.call(tool, request).unwrap();
            assert_eq!(server.host().authorized[before], predicted, "{tool}");
        }
        assert_eq!(
            server
                .host()
                .authorized
                .last()
                .unwrap()
                .destination
                .as_deref(),
            Some("memory://saved.pdf")
        );
        // What call refuses, intent_for refuses with the same code.
        let stale = json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "describe"}});
        for request in [
            stale,
            json!({"pdf_id": "pdf-unknown", "revision": current, "query": {"kind": "describe"}}),
        ] {
            assert_eq!(
                server.intent_for("inspect_pdf", &request).unwrap_err().code,
                server.call("inspect_pdf", request).unwrap_err().code
            );
        }
        assert_eq!(
            server.intent_for("pdf_edit", &json!({})).unwrap_err(),
            server.call("pdf_edit", json!({})).unwrap_err()
        );
    }

    /// A budget that cannot hold the next edit refuses it before the
    /// session commits: no revision, no kept base, no staged asset changes.
    #[test]
    fn a_retained_byte_refusal_leaves_no_trace() {
        let Some((mut server, pdf_id, revision)) = opened() else {
            return;
        };
        let stamped = apply(
            &mut server,
            &pdf_id,
            &revision,
            PdfOperationKind::StampImage,
        )
        .unwrap();
        let before = snapshot(&server, &pdf_id);
        assert_eq!(before.1.len(), 2, "the stamp keeps its base");
        assert_eq!(before.2, representative_png().len());
        server.limits.max_retained_bytes = server.retained_bytes();
        let refused = apply(
            &mut server,
            &pdf_id,
            &stamped["revision"],
            PdfOperationKind::Rotate,
        )
        .unwrap_err();
        assert_eq!(refused.code, PdfToolErrorCode::LimitExceeded, "{refused}");
        assert_eq!(snapshot(&server, &pdf_id), before);
        // The stamp still re-verifies from its staged asset.
        let verified = server
            .call(
                "verify_pdf_edits",
                json!({"pdf_id": pdf_id, "revision": stamped["revision"]}),
            )
            .unwrap();
        assert_eq!(verified["status"], "verified", "{verified:#}");
    }

    /// A response over the result budget is refused before the commit too.
    #[test]
    fn a_result_byte_refusal_leaves_no_trace() {
        let Some((mut server, pdf_id, revision)) = opened() else {
            return;
        };
        let before = snapshot(&server, &pdf_id);
        server.limits.max_result_bytes = 2048;
        let refused = apply(&mut server, &pdf_id, &revision, PdfOperationKind::Rotate).unwrap_err();
        assert_eq!(refused.code, PdfToolErrorCode::LimitExceeded, "{refused}");
        assert_eq!(snapshot(&server, &pdf_id), before);
    }

    /// Save re-derives the edit instead of trusting its receipt: when the
    /// replay no longer produces these bytes (here, the staged stamp asset
    /// swapped for another image), verify reports failed and save
    /// publishes nothing.
    #[test]
    fn save_publishes_nothing_that_no_longer_re_derives() {
        let Some((mut server, pdf_id, revision)) = opened() else {
            return;
        };
        let stamped = apply(
            &mut server,
            &pdf_id,
            &revision,
            PdfOperationKind::StampImage,
        )
        .unwrap();
        let other = image::RgbImage::from_pixel(40, 20, image::Rgb([10, 160, 60]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(other)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        server.documents[&pdf_id].hooks.stage(BTreeMap::from([(
            REPRESENTATIVE_ASSET.to_string(),
            Arc::from(png),
        )]));
        let verified = server
            .call(
                "verify_pdf_edits",
                json!({"pdf_id": pdf_id, "revision": stamped["revision"]}),
            )
            .unwrap();
        assert_eq!(verified["status"], "failed", "{verified:#}");
        assert!(!verified["verification"]["differences"]
            .as_array()
            .unwrap()
            .is_empty());
        let refused = server
            .call(
                "save_pdf",
                json!({"pdf_id": pdf_id, "revision": stamped["revision"]}),
            )
            .unwrap_err();
        assert_eq!(
            refused.code,
            PdfToolErrorCode::VerificationFailed,
            "{refused}"
        );
        assert!(server.host().published.is_empty());
    }

    /// The default request budget fits a transaction of the most edits the
    /// core applies, each one overlay text as long as the core draws, every
    /// character JSON-escaped (6 bytes); and a stamp names its image by
    /// reference, so no request carries the core's 8 MiB of image bytes
    /// (10.7 MiB as base64). The core does not bound an edit's own lists
    /// (overlay operations, fill fields, annotations), so this budget,
    /// stricter than the core, is what bounds them.
    #[test]
    fn the_request_budget_fits_the_most_edits_each_drawing_the_longest_text() {
        let limits = PdfToolLimits::default();
        let core = PdfLimits::CURRENT;
        assert_eq!(limits.max_operations, core.max_transaction_edits);
        let text: String = std::iter::repeat_n('\u{1}', core.max_drawn_text_chars).collect();
        let edit = PdfOperation::Overlay {
            operations: vec![OverlayOp::Text(OverlayText {
                page: 1,
                x: 72.0,
                y: 72.0,
                text,
                size: 10.0,
                align: OverlayAlign::Left,
            })],
        };
        let request = json!({
            "pdf_id": format!("pdf-{}-1", "0".repeat(24)),
            "transaction": {
                "base_revision": PdfRevision::of(b""),
                "edits": vec![edit; limits.max_operations],
            },
        });
        let size = serialized_size(&request).unwrap();
        assert!(
            size > limits.max_operations * core.max_drawn_text_chars * 6,
            "the text was not escaped: {size}"
        );
        assert!(
            size <= limits.max_request_bytes,
            "{size} > {}",
            limits.max_request_bytes
        );
        let stamp = serde_json::to_string(&schema_for!(ApplyPdfEditsRequest)).unwrap();
        assert!(
            stamp.contains("\"asset\""),
            "stamp_image names an asset reference"
        );
    }

    #[test]
    fn password_values_are_redacted_at_any_depth() {
        let redacted = redact_passwords(json!({
            "source": "a.pdf",
            "password": "one",
            "nested": [{"userPassword": "two", "keep": "three"}],
            "Passphrase": {"deep": "four"},
        }));
        let text = redacted.to_string();
        for secret in ["one", "two", "four"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        assert_eq!(redacted["nested"][0]["keep"], "three");
        assert_eq!(redacted["source"], "a.pdf");
    }
}
