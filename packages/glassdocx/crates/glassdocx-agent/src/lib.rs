//! Five canonical tools. Source resolution, authorization, publication and audit
//! are injected host capabilities; there is no ambient filesystem access.
use std::collections::BTreeMap;

use glassdocx_core::*;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

mod create_assets;
pub use create_assets::{DocxAssetPlacement, DocxCreateAsset, DocxCreateContent, DocxCreateHeader};
mod edit_assets;
pub use edit_assets::{DocxAssetOperation, DocxToolOperation, DocxToolTransaction};

mod mcp;
pub use mcp::McpSession;

#[cfg(feature = "conformance")]
pub mod conformance;

pub const TOOL_NAMES: [&str; 5] = [
    "open_docx",
    "inspect_docx",
    "apply_docx_edits",
    "verify_docx_edits",
    "save_docx",
];
pub const CONTRACT_VERSION: u32 = 30;
/// Maximum JSON-encoded length of host source, destination and published references.
pub const MAX_REFERENCE_BYTES: usize = 4096;
const MIB: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenDocxRequest {
    /// A host-resolved reference, never a path interpreted by this crate.
    pub source: Option<String>,
    /// A new document. Every creation field (title, creator, created,
    /// paragraphs, first_page_header) goes inside this object.
    pub create: Option<DocxCreateContent>,
    /// Host-resolved image placements, within the limits open_docx states.
    #[serde(default)]
    pub create_assets: Vec<DocxCreateAsset>,
}
impl OpenDocxRequest {
    fn intent(&self) -> Result<DocxToolIntent, EditSessionError> {
        if self.source.is_some() == self.create.is_some() {
            return Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Provide exactly one of source or create",
            ));
        }
        if let Some(source) = &self.source {
            validate_reference(source)?;
        }
        create_assets::validate(self.create.as_ref(), &self.create_assets)?;
        Ok(DocxToolIntent {
            action: DocxToolAction::Open,
            source: self.source.clone(),
            asset_sources: self
                .create_assets
                .iter()
                .map(|asset| asset.source_ref.clone())
                .collect(),
            source_revision: None,
            destination: None,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxQuery {
    Structure,
    Paragraphs {
        part: Option<String>,
    },
    Find {
        text: String,
    },
    /// Each table's rows and cells with paragraph_ordinals, not anchors:
    /// take a cell's anchor from the paragraphs (or find) record with that
    /// ordinal.
    Tables,
    /// Retained media parts, including unused assets; no display geometry.
    Images,
    /// Retained DrawingML occurrences with paragraph anchors and explicit twip edit sizes.
    ImagePlacements,
    Links,
    Comments,
    TrackedChanges,
    /// Each section's paragraph range, start, declared page and title page,
    /// and the header and footer each variant (default, first, even) draws:
    /// its own, inherited from an earlier section, or blank (`part` null
    /// where `shown`).
    Sections,
    /// Footnotes and endnotes (not separators): text, first-paragraph
    /// anchor, and the paragraph holding the reference.
    Notes,
    /// Bookmark names and ids, and the paragraph each starts in.
    Bookmarks,
    /// Simple and complex fields: kind, instruction and the result the
    /// saving application cached, never recomputed.
    Fields,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectDocxRequest {
    pub docx_id: String,
    pub revision: DocxRevision,
    pub query: DocxQuery,
    /// Omit for the first page; otherwise pass next_cursor verbatim. The token
    /// is bound to this handle, revision and complete query, not to page size.
    #[serde(default)]
    pub cursor: Option<String>,
    /// At most 100 records; the response byte budget can end a page earlier.
    #[serde(default = "default_limit")]
    pub limit: usize,
}
fn default_limit() -> usize {
    50
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyDocxEditsRequest {
    pub docx_id: String,
    pub transaction: DocxToolTransaction,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyDocxEditsRequest {
    pub docx_id: String,
    pub revision: DocxRevision,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveDocxRequest {
    pub docx_id: String,
    pub revision: DocxRevision,
    /// Omit to let the host choose its normal versioned destination.
    pub destination: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxToolAction {
    Open,
    Inspect,
    Apply,
    Verify,
    Save,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocxToolIntent {
    pub action: DocxToolAction,
    pub source: Option<String>,
    /// All additional read references; hosts authorize these before hydration.
    #[serde(default)]
    pub asset_sources: Vec<String>,
    pub source_revision: Option<DocxRevision>,
    pub destination: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocxOutputRef {
    pub reference: String,
    pub revision: DocxRevision,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocxToolTrace {
    pub contract_version: u32,
    pub tool: String,
    pub request: Value,
    pub result: Value,
}

/// A host must authorize before resolving sources or publishing bytes. On Save,
/// it must validate source_revision and apply its destination/version policy.
/// Published output references must fit 4096 JSON-encoded bytes; the server
/// reserves that room before invoking publication. Hosts own trace retention.
pub trait DocxToolHost {
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), String>;
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String>;
    /// Read only an authorized PNG/JPEG asset. Enforce max_bytes before loading
    /// (including a bounded read for growth races). Default hosts refuse assets.
    fn resolve_asset(&mut self, _reference: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
        Err("This host does not provide image asset resolution".into())
    }
    fn write_output(
        &mut self,
        intent: &DocxToolIntent,
        bytes: &[u8],
    ) -> Result<DocxOutputRef, String>;
    /// Retain a private working copy before creation or an edit is acknowledged. This is
    /// not publication: never replace the source or replay the transaction.
    /// Return true only after both bytes and their recovery handle are durable.
    /// A failure refuses creation or the edit atomically. Stateless hosts may opt out.
    fn retain_draft(
        &mut self,
        _id: &str,
        _intent: &DocxToolIntent,
        _bytes: &[u8],
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn record_trace(&mut self, trace: &DocxToolTrace) -> Result<(), String>;
}
#[derive(Debug, Clone)]
pub struct DocxToolLimits {
    pub max_documents: usize,
    /// Retained bytes across every open handle: each handle's live
    /// revision, its bounded session history (snapshots plus the retained
    /// transaction/receipt metadata behind each), and the pinned pre-edit
    /// base used for independent replay. The session accounts all of it
    /// exactly; the apply admission below projects the post-commit total.
    pub max_retained_bytes: usize,
    pub max_result_bytes: usize,
    pub max_request_bytes: usize,
    pub max_operations: usize,
}
impl Default for DocxToolLimits {
    fn default() -> Self {
        Self {
            max_documents: 16,
            max_retained_bytes: 512 * 1024 * 1024,
            max_result_bytes: 64 * 1024,
            max_request_bytes: 2 * 1024 * 1024,
            max_operations: 128,
        }
    }
}
/// One open document: the canonical handle owns a bounded edit session.
/// The session is the single owner of retained edit state — revision guard,
/// snapshot history, the last transaction and its receipt for independent
/// replay — so verify/save never keep a second copy. The pinned pre-edit
/// source bytes are the one thing the session does not retain (it keeps
/// parsed snapshots, and history frames can be trimmed).
struct OpenDocument {
    session: EditSession<DocxDocument>,
    source: Option<String>,
    source_revision: Option<DocxRevision>,
    /// The bytes the session's `last_transaction` was applied to. Set only
    /// when that transaction is, and read only through
    /// [`OpenDocument::retained_replay`].
    retained_base: Option<Vec<u8>>,
    /// The current immutable revision has passed independent replay. Any
    /// committed edit clears this; verify followed by save reuses that proof.
    replay_verified: bool,
}
impl OpenDocument {
    fn verify_retained(&mut self) -> Result<Option<DocxEditReceipt>, EditSessionError> {
        let replay = self.retained_replay()?;
        if self.replay_verified {
            return Ok(self.session.last_receipt().cloned());
        }
        let receipt = match replay {
            Some((base, transaction)) => Some(verify_transaction(
                base.to_vec(),
                transaction,
                self.session.document()?.source_bytes(),
            )?),
            None => {
                DocxDocument::open(self.session.document()?.source_bytes().to_vec())
                    .map_err(|message| error(EditSessionErrorCode::VerificationFailed, message))?;
                None
            }
        };
        self.replay_verified = true;
        Ok(receipt)
    }
    fn retained_bytes(&self) -> usize {
        self.session.retained_bytes().saturating_add(
            self.retained_base
                .as_ref()
                .map(|base| base.len())
                .unwrap_or(0),
        )
    }
    /// The pinned pre-edit base and the transaction applied to it. The two
    /// are committed together and are meaningless apart, so a divergence is
    /// an error rather than a missing replay: verify and save use this to
    /// decide whether to re-derive the receipt, and quietly skipping that
    /// gate would publish an unreplayed edit.
    fn retained_replay(&self) -> Result<Option<(&[u8], &DocxTransaction)>, EditSessionError> {
        match (
            self.retained_base.as_deref(),
            self.session.last_transaction(),
        ) {
            (Some(base), Some(transaction)) => Ok(Some((base, transaction))),
            (None, None) => Ok(None),
            _ => Err(error(
                EditSessionErrorCode::VerificationFailed,
                "This handle's pinned replay base and retained transaction disagree; \
                 reopen the document",
            )),
        }
    }
}
pub struct DocxToolServer<H: DocxToolHost> {
    host: H,
    documents: BTreeMap<String, OpenDocument>,
    next_id: u64,
    session_id: String,
    limits: DocxToolLimits,
}
impl<H: DocxToolHost> DocxToolServer<H> {
    pub fn new(host: H, limits: DocxToolLimits) -> Self {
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
    pub fn with_session_id(host: H, limits: DocxToolLimits, session_id: String) -> Self {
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
    pub fn close(&mut self, id: &str) -> bool {
        self.documents.remove(id).is_some()
    }
    /// Resolve policy-visible source/output references before executing a tool.
    /// This reads retained metadata only; it performs no IO or authorization.
    pub fn intent_for(
        &self,
        tool: &str,
        request: &Value,
    ) -> Result<DocxToolIntent, EditSessionError> {
        match tool {
            "open_docx" => {
                let request: OpenDocxRequest = parse(request.clone())?;
                request.intent()
            }
            "inspect_docx" => {
                let request: InspectDocxRequest = parse(request.clone())?;
                Ok(Self::intent(
                    self.entry(&request.docx_id, &request.revision)?,
                    DocxToolAction::Inspect,
                    None,
                ))
            }
            "apply_docx_edits" => {
                let request: ApplyDocxEditsRequest = parse(request.clone())?;
                let revision = request.transaction.base_revision.as_ref().ok_or_else(|| {
                    error(
                        EditSessionErrorCode::InvalidRequest,
                        "transaction.base_revision is required",
                    )
                })?;
                let mut intent = Self::intent(
                    self.entry(&request.docx_id, revision)?,
                    DocxToolAction::Apply,
                    None,
                );
                intent.asset_sources = request.transaction.asset_sources()?;
                Ok(intent)
            }
            "verify_docx_edits" => {
                let request: VerifyDocxEditsRequest = parse(request.clone())?;
                Ok(Self::intent(
                    self.entry(&request.docx_id, &request.revision)?,
                    DocxToolAction::Verify,
                    None,
                ))
            }
            "save_docx" => {
                let request: SaveDocxRequest = parse(request.clone())?;
                Ok(Self::intent(
                    self.entry(&request.docx_id, &request.revision)?,
                    DocxToolAction::Save,
                    request.destination,
                ))
            }
            _ => Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Unknown GlassDocx tool",
            )),
        }
    }
    pub fn call(&mut self, tool: &str, request: Value) -> Result<Value, EditSessionError> {
        if serialized_size(&request)? > self.limits.max_request_bytes {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                "The request exceeds this host's byte budget",
            ));
        }
        let response = (|| match tool {
            "open_docx" => self.open(parse(request.clone())?),
            "inspect_docx" => self.inspect(parse(request.clone())?),
            "apply_docx_edits" => self.apply(parse(request.clone())?),
            "verify_docx_edits" => self.verify(parse(request.clone())?),
            "save_docx" => self.save(parse(request.clone())?),
            _ => Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Unknown GlassDocx tool",
            )),
        })();
        let trace = DocxToolTrace {
            contract_version: CONTRACT_VERSION,
            tool: tool.into(),
            request,
            result: match &response {
                Ok(value) => value.clone(),
                Err(failure) => json!({"error": failure}),
            },
        };
        if let Err(failure) = self.host.record_trace(&trace) {
            // A successful save is already published; preserve its output reference
            // so a caller can recover instead of unknowingly publishing a duplicate.
            return match response {
                Ok(mut result) => {
                    result["audit_error"] = json!(bounded_message(&failure, 256));
                    result["completion_state"] = json!("audit_failed");
                    Ok(result)
                }
                Err(original) => Err(error(
                    original.code,
                    format!(
                        "{}; audit persistence also failed: {failure}",
                        original.message
                    ),
                )),
            };
        }
        response
    }
    fn check_result(&self, value: &Value) -> Result<(), EditSessionError> {
        check_result_size(self.limits.max_result_bytes, value)
    }
    fn retained_bytes(&self) -> usize {
        self.documents.values().fold(0, |total, entry| {
            total.saturating_add(entry.retained_bytes())
        })
    }
    fn check_revision_hash(revision: &DocxRevision) -> Result<(), EditSessionError> {
        if revision.content_hash.len() != 64
            || !revision
                .content_hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Invalid revision.content_hash: expected exactly 64 hexadecimal characters. Copy the complete revision object from the latest inspect/open/edit result.",
            ));
        }
        Ok(())
    }

    /// The looked-up entry is on the requested revision, or a typed
    /// stale-revision error. Shared by the read and mutable entry paths so
    /// neither duplicates the check.
    fn check_revision_current(
        entry: &OpenDocument,
        revision: &DocxRevision,
    ) -> Result<(), EditSessionError> {
        if entry.session.document()?.revision() != revision {
            return Err(error(
                EditSessionErrorCode::StaleRevision,
                "The revision changed; this call made no changes. Copy the revision from the latest successful apply_docx_edits result for this same docx_id (or its open result if unedited), then call inspect_docx and re-read anchors before composing another edit. Do not reuse the stale revision or reopen the source, which would omit unsaved edits.",
            ));
        }
        Ok(())
    }
    fn unknown_docx_id_error() -> EditSessionError {
        error(
            EditSessionErrorCode::InvalidRequest,
            "Unknown or closed docx_id; open the document again",
        )
    }

    fn entry(&self, id: &str, revision: &DocxRevision) -> Result<&OpenDocument, EditSessionError> {
        Self::check_revision_hash(revision)?;
        let entry = self
            .documents
            .get(id)
            .ok_or_else(Self::unknown_docx_id_error)?;
        Self::check_revision_current(entry, revision)?;
        Ok(entry)
    }
    fn intent(
        entry: &OpenDocument,
        action: DocxToolAction,
        destination: Option<String>,
    ) -> DocxToolIntent {
        DocxToolIntent {
            action,
            source: entry.source.clone(),
            asset_sources: Vec::new(),
            source_revision: entry.source_revision.clone(),
            destination,
        }
    }
    fn authorize(&mut self, intent: &DocxToolIntent) -> Result<(), EditSessionError> {
        self.host
            .authorize(intent)
            .map_err(|message| error(EditSessionErrorCode::EditRefused, message))
    }
    fn open(&mut self, request: OpenDocxRequest) -> Result<Value, EditSessionError> {
        let intent = request.intent()?;
        if self.documents.len() >= self.limits.max_documents {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                "This session reached its document limit; start a new session or ask the host to close a handle",
            ));
        }
        self.authorize(&intent)?;
        let (document, resolved_assets) =
            match &request.source {
                Some(reference) => (
                    DocxDocument::open(self.host.resolve_source(reference).map_err(|message| {
                        error(EditSessionErrorCode::InvalidDocument, message)
                    })?),
                    Vec::new(),
                ),
                None => {
                    let (spec, assets) = create_assets::hydrate(
                        &mut self.host,
                        request.create.expect("validated create"),
                        &request.create_assets,
                    )?;
                    (DocxDocument::create(&spec), assets)
                }
            };
        let document =
            document.map_err(|message| error(EditSessionErrorCode::InvalidDocument, message))?;
        // One retained revision, not a deep history: these five tools expose
        // no undo, and the only thing that reads a prior snapshot is
        // independent replay, which needs exactly the one before the live
        // revision. Deeper history would be retained bytes nothing can
        // reach. The host's retained-byte budget is still the ceiling, and
        // the global check below guards the sum across every open handle.
        let session = EditSession::new(
            document,
            EditSessionLimits {
                max_history_revisions: 1,
                max_history_bytes: self.limits.max_retained_bytes,
                max_events: 256,
            },
        )?;
        if self
            .retained_bytes()
            .saturating_add(session.retained_bytes())
            > self.limits.max_retained_bytes
        {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                "Opening this document exceeds the retained-byte budget",
            ));
        }
        // Hash host namespace strings so unbounded run ids cannot enlarge every
        // response. This is identity separation, not an authorization token.
        let namespace = format!("{:x}", Sha256::digest(self.session_id.as_bytes()));
        let id = format!("docx-{}-{}", &namespace[..24], self.next_id);
        let next_id = self.next_id.checked_add(1).ok_or_else(|| {
            error(
                EditSessionErrorCode::ResourceLimit,
                "Document handle space exhausted",
            )
        })?;
        let descriptor = session.document()?.descriptor();
        let mut warnings = descriptor.review_warnings.clone();
        warnings.extend(descriptor.comment_thread_warning.iter().cloned());
        warnings.push("Pagination and rendered-page verification require a layout adapter; this tool server verifies retained package semantics.".into());
        let mut response = json!({"contract_version":CONTRACT_VERSION,"docx_id":id,"revision":session.document()?.revision(),"structure":descriptor.structure,"capabilities":descriptor.capabilities,"limits":descriptor.limits,"limitations":descriptor.limitations,"limitations_complete":descriptor.limitations_complete,"complete":true,"warnings":warnings,"creation_assets":resolved_assets});
        self.check_result(&response)?;
        if request.source.is_none() {
            let retained =
                self.host
                    .retain_draft(&id, &intent, session.document()?.source_bytes())
                    .map_err(|message| {
                        error(EditSessionErrorCode::EditRefused,
                    format!("Could not retain the new document; no handle was opened: {message}"))
                    })?;
            response["recovery_available"] = json!(retained);
            response["completion_state"] = json!("created_not_saved");
        }
        self.next_id = next_id;
        let source_revision = match request.source.as_ref() {
            Some(_) => Some(session.document()?.revision().clone()),
            None => None,
        };
        self.documents.insert(
            id,
            OpenDocument {
                session,
                source: request.source,
                source_revision,
                retained_base: None,
                replay_verified: false,
            },
        );
        Ok(response)
    }
    fn inspect(&mut self, request: InspectDocxRequest) -> Result<Value, EditSessionError> {
        let entry = self.entry(&request.docx_id, &request.revision)?;
        let intent = Self::intent(entry, DocxToolAction::Inspect, None);
        self.authorize(&intent)?;
        let entry = self.entry(&request.docx_id, &request.revision)?;
        let descriptor = entry.session.document()?.descriptor();
        let offset = match &request.cursor {
            None => 0,
            Some(cursor) => {
                let offset = cursor
                    .split(':')
                    .nth(1)
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or_else(|| {
                        error(
                            EditSessionErrorCode::InvalidRequest,
                            "Invalid inspection cursor; start this query without a cursor",
                        )
                    })?;
                if cursor != &inspection_cursor(&request, offset)? {
                    return Err(error(EditSessionErrorCode::InvalidRequest, "Inspection cursor belongs to a different handle, revision or query; start this query without a cursor"));
                }
                offset
            }
        };
        // Computed on demand, never kept in the descriptor every edit rebuilds.
        let document = entry.session.document()?;
        let read = |selected: bool| selected.then_some(document);
        let image_placements = read(matches!(request.query, DocxQuery::ImagePlacements))
            .map(DocxDocument::image_placements)
            .transpose()
            .map_err(invalid_document)?;
        let sections = read(matches!(request.query, DocxQuery::Sections))
            .map(DocxDocument::sections)
            .transpose()
            .map_err(invalid_document)?;
        let notes = read(matches!(request.query, DocxQuery::Notes))
            .map(DocxDocument::notes)
            .transpose()
            .map_err(invalid_document)?;
        let bookmarks = read(matches!(request.query, DocxQuery::Bookmarks))
            .map(DocxDocument::bookmarks)
            .transpose()
            .map_err(invalid_document)?;
        let fields = read(matches!(request.query, DocxQuery::Fields))
            .map(DocxDocument::fields)
            .transpose()
            .map_err(invalid_document)?;
        // Keep inspection memory bounded: serialize only the requested page,
        // never clone the full descriptor into a second JSON document.
        let (total, records): (usize, Box<dyn Iterator<Item = Value> + '_>) = match &request.query {
            DocxQuery::Structure => (1, Box::new(std::iter::once(json!(descriptor.structure)))),
            DocxQuery::Paragraphs { part } => {
                let matching = descriptor
                    .paragraphs
                    .iter()
                    .filter(move |p| part.as_ref().is_none_or(|part| &p.anchor.part == part));
                let total = matching.clone().count();
                (
                    total,
                    Box::new(matching.skip(offset).map(|p| {
                        let mut record = json!(p);
                        record["text_scalar_count"] = json!(p.text.chars().count());
                        record
                    })),
                )
            }
            DocxQuery::Find { text } => {
                if text.trim().is_empty() {
                    return Err(error(
                        EditSessionErrorCode::InvalidRequest,
                        "Search text cannot be empty",
                    ));
                }
                let needle = text.to_lowercase();
                // A text box Word saved twice is found once, in the copy edits address.
                let matches = move |p: &&DocxParagraph| {
                    !p.is_alternate_fallback() && p.text.to_lowercase().contains(&needle)
                };
                let total = descriptor.paragraphs.iter().filter(matches.clone()).count();
                (total, Box::new(descriptor.paragraphs.iter().filter(matches).skip(offset).map(|p| json!({"anchor":p.anchor,"paragraph_ordinal":p.ordinal,"text":p.text,"text_scalar_count":p.text.chars().count()}))))
            }
            DocxQuery::Tables => page(&descriptor.tables, offset),
            DocxQuery::Images => page(&descriptor.images, offset),
            DocxQuery::ImagePlacements => page(
                &image_placements
                    .as_ref()
                    .expect("selected image placement query")
                    .placements,
                offset,
            ),
            DocxQuery::Links => page(&descriptor.links, offset),
            DocxQuery::Comments => page(&descriptor.comments, offset),
            DocxQuery::TrackedChanges => page(&descriptor.tracked_changes, offset),
            DocxQuery::Sections => page(
                sections.as_deref().expect("selected sections query"),
                offset,
            ),
            DocxQuery::Notes => page(notes.as_deref().expect("selected notes query"), offset),
            DocxQuery::Bookmarks => page(
                bookmarks.as_deref().expect("selected bookmarks query"),
                offset,
            ),
            DocxQuery::Fields => page(fields.as_deref().expect("selected fields query"), offset),
        };
        if offset > total {
            return Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Inspection cursor is outside this result set",
            ));
        }
        let mut items = Vec::new();
        let mut bytes = 0usize;
        let record_budget = self.limits.max_result_bytes.saturating_sub(4096);
        if offset < total {
            for record in records.take(request.limit.clamp(1, 100)) {
                let size = serde_json::to_vec(&record)
                    .map_err(|e| error(EditSessionErrorCode::InvalidDocument, e.to_string()))?
                    .len();
                if bytes.saturating_add(size) > record_budget {
                    if items.is_empty() {
                        return Err(error(EditSessionErrorCode::ResourceLimit,"A single record exceeds the result byte budget; use a narrower inspection query"));
                    }
                    break;
                }
                bytes += size;
                items.push(record);
            }
        }
        let next = offset + items.len();
        let next_cursor = (next < total)
            .then(|| inspection_cursor(&request, next))
            .transpose()?;
        let warnings = match request.query {
            DocxQuery::Comments => descriptor
                .comment_thread_warning
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            DocxQuery::TrackedChanges => descriptor.review_warnings.clone(),
            DocxQuery::ImagePlacements => image_placements
                .as_ref()
                .expect("selected image placement query")
                .warnings
                .clone(),
            DocxQuery::Sections => vec![SECTIONS_WARNING.into()],
            DocxQuery::Fields => vec![FIELDS_WARNING.into()],
            _ => Vec::new(),
        };
        let result = json!({"contract_version":CONTRACT_VERSION,"docx_id":request.docx_id,"revision":request.revision,"items":items,"total":total,"complete":next==total,"next_cursor":next_cursor,"warnings":warnings});
        self.check_result(&result)?;
        Ok(result)
    }
    fn apply(&mut self, request: ApplyDocxEditsRequest) -> Result<Value, EditSessionError> {
        if request.transaction.edits.len() > self.limits.max_operations {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                "The transaction exceeds this host's operation budget",
            ));
        }
        let base_revision = request.transaction.base_revision.clone().ok_or_else(|| {
            error(
                EditSessionErrorCode::InvalidRequest,
                "apply_docx_edits requires transaction.base_revision",
            )
        })?;
        let entry = self.entry(&request.docx_id, &base_revision)?;
        let mut intent = Self::intent(entry, DocxToolAction::Apply, None);
        intent.asset_sources = request.transaction.asset_sources()?;
        self.authorize(&intent)?;
        let widths = request.transaction.replaced_widths(
            self.entry(&request.docx_id, &base_revision)?
                .session
                .document()?,
        )?;
        let (transaction, edit_assets) = request.transaction.hydrate(&mut self.host, &widths)?;
        // Snapshot the budget inputs before the entry borrow below: the
        // admission closure must not borrow the server while the entry does.
        let max_retained = self.limits.max_retained_bytes;
        let max_result = self.limits.max_result_bytes;
        let total_before = self.retained_bytes();
        let transaction_bytes = serialized_size(&transaction)?;
        let docx_id = request.docx_id.clone();
        let mut recovery_available = false;
        let receipt = {
            // Split the two owned capabilities so checkpoint admission runs
            // inside the session's atomic apply, before its live commit.
            let host = &mut self.host;
            let entry = self
                .documents
                .get_mut(&request.docx_id)
                .expect("validated handle");
            let base = entry.session.document()?.source_bytes().to_vec();
            // The pinned base is replaced, not accumulated: subtract the
            // base being replaced so the projection is the exact
            // post-commit total rather than a conservative overestimate.
            let replaced_base = entry.retained_base.as_ref().map_or(0, Vec::len);
            // The session owns the apply; the host only admits it. Both
            // budget checks run inside `apply_if`, atomically with the
            // commit: a refusal leaves the document, history, events, and
            // retained metadata exactly as they were — no ghost Applied
            // event, no retained edit pointing at a rolled-back document.
            // `apply_if` fails closed on verification, so the old post-apply
            // passed check is subsumed. The result gate runs against the
            // exact response bytes the caller would receive.
            let receipt = entry.session.apply_if(&transaction, |output, receipt| {
                // Exact post-commit projection: the current total, minus the
                // replaced base, plus the new base, the new live document
                // (the old live stays retained as a history frame), and the
                // newly retained transaction/receipt metadata (the previous
                // pair stays retained inside its history frame). History
                // trimming can only shrink the real total afterwards, so
                // this projection is an upper bound, exact when no trim
                // fires — it never under-counts.
                let projected = total_before
                    .saturating_sub(replaced_base)
                    .saturating_add(base.len())
                    .saturating_add(output.byte_len())
                    .saturating_add(transaction_bytes)
                    .saturating_add(serialized_size(receipt)?);
                if projected > max_retained {
                    return Err(error(
                        EditSessionErrorCode::ResourceLimit,
                        "The edited document exceeds the retained-byte budget",
                    ));
                }
                let response = json!({"contract_version":CONTRACT_VERSION,"docx_id":docx_id,"revision":receipt.output_revision,"receipt":receipt,"complete":true,"completion_state":"edited_not_saved","warnings":[],"edit_assets":edit_assets});
                check_result_size(max_result, &response)?;
                if receipt.output_revision != receipt.base_revision {
                    recovery_available = host.retain_draft(&docx_id, &intent, output.source_bytes())
                        .map_err(|message| error(EditSessionErrorCode::EditRefused,
                            format!("Could not retain the working draft; edit was not applied: {message}")))?;
                }
                Ok(())
            })?;
            // Pinned only when the revision moved: `apply_if` leaves the
            // retained transaction alone for a transaction that committed
            // nothing, and a base pinned against a transaction that is not
            // the one that produced the live bytes is not a replay base.
            if receipt.output_revision != receipt.base_revision {
                entry.retained_base = Some(base);
                entry.replay_verified = false;
            }
            receipt
        };
        // Admitted above against these exact bytes; no second gate here, so a
        // refusal can never strand a committed-but-unreturnable edit.
        Ok(
            json!({"contract_version":CONTRACT_VERSION,"docx_id":request.docx_id,"revision":receipt.output_revision,"receipt":receipt,"complete":true,"completion_state":"edited_not_saved","recovery_available":recovery_available,"warnings":[],"edit_assets":edit_assets}),
        )
    }
    fn verify(&mut self, request: VerifyDocxEditsRequest) -> Result<Value, EditSessionError> {
        let intent = {
            let entry = self.entry(&request.docx_id, &request.revision)?;
            Self::intent(entry, DocxToolAction::Verify, None)
        };
        self.authorize(&intent)?;
        self.entry(&request.docx_id, &request.revision)?;
        // Independent replay: the pinned pre-edit bytes plus the session's
        // retained transaction, re-derived against the live document once per
        // immutable revision. A repeated verify/save reuses that proof.
        let receipt = self
            .documents
            .get_mut(&request.docx_id)
            .expect("validated handle")
            .verify_retained()?;
        let result = json!({"contract_version":CONTRACT_VERSION,"docx_id":request.docx_id,"revision":request.revision,"semantic_verified":true,"rendered_pages_verified":false,"receipt":receipt,"complete":true,"warnings":["Rendered pages were not verified by this core-only adapter."]});
        self.check_result(&result)?;
        Ok(result)
    }
    fn save(&mut self, request: SaveDocxRequest) -> Result<Value, EditSessionError> {
        let entry = self.entry(&request.docx_id, &request.revision)?;
        if let Some(destination) = &request.destination {
            validate_reference(destination)?;
        }
        let intent = Self::intent(entry, DocxToolAction::Save, request.destination);
        self.authorize(&intent)?;
        self.entry(&request.docx_id, &request.revision)?;
        // A successful replay is reusable only while this immutable revision
        // remains current; every committed edit clears that proof.
        self.documents
            .get_mut(&request.docx_id)
            .expect("validated handle")
            .verify_retained()?;
        let entry = self.entry(&request.docx_id, &request.revision)?;
        let bytes = entry.session.document()?.source_bytes().to_vec();
        let preservation = entry
            .session
            .last_receipt()
            .map(|receipt| receipt.preservation.clone());
        let metadata_size = serde_json::to_vec(&preservation)
            .map_err(|e| error(EditSessionErrorCode::InvalidDocument, e.to_string()))?
            .len();
        if metadata_size.saturating_add(8192) > self.limits.max_result_bytes {
            return Err(error(EditSessionErrorCode::ResourceLimit,"The preservation report exceeds the result budget; this document has not been published"));
        }
        let output = self
            .host
            .write_output(&intent, &bytes)
            .map_err(|message| error(EditSessionErrorCode::EditRefused, message))?;
        if output.revision != request.revision {
            return Err(error(
                EditSessionErrorCode::VerificationFailed,
                format!(
                    "Host published {} but reported a different content revision",
                    output.reference
                ),
            ));
        }
        Ok(
            json!({"contract_version":CONTRACT_VERSION,"docx_id":request.docx_id,"revision":request.revision,"output":output,"preservation":preservation,"complete":true,"completion_state":"saved","warnings":[]}),
        )
    }
}
/// Count encoded metadata without allocating a second descriptor-sized buffer.
/// The result-byte gate as a free function: the apply admission closure
/// runs it while the document entry is mutably borrowed and `&self` is
/// unavailable. The method above delegates to it everywhere else.
fn check_result_size(max_result_bytes: usize, value: &Value) -> Result<(), EditSessionError> {
    // Reserve room for the bounded audit-failure annotation after a mutation.
    if serialized_size(value)? > max_result_bytes.saturating_sub(2048) {
        return Err(error(EditSessionErrorCode::ResourceLimit,"The result exceeds this host's byte budget; use a smaller transaction or narrower query"));
    }
    Ok(())
}
fn serialized_size(value: &impl Serialize) -> Result<usize, EditSessionError> {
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
    serde_json::to_writer(&mut counter, value)
        .map_err(|e| error(EditSessionErrorCode::InvalidDocument, e.to_string()))?;
    Ok(counter.0)
}
/// One page of already-typed records, serialized only as far as it is read.
fn page<T: Serialize>(
    records: &[T],
    offset: usize,
) -> (usize, Box<dyn Iterator<Item = Value> + '_>) {
    (
        records.len(),
        Box::new(records.iter().skip(offset).map(|record| json!(record))),
    )
}
fn invalid_document(message: String) -> EditSessionError {
    error(EditSessionErrorCode::InvalidDocument, message)
}
const SECTIONS_WARNING: &str = "Header and footer inheritance follows Word (ECMA-376 17.10); \
     LibreOffice 26.8 shows the previous section's default on a later section's different \
     first page instead. set_header_footer sets the first section's default unless given a \
     variant or a zero-based section ordinal; set_page_setup sets every section unless given \
     one.";
const FIELDS_WARNING: &str = "cached_result is the value the saving application stored; \
     GlassDocx never recomputes fields, and layout_dependent results change with pagination. \
     Paragraph text still includes each complex field's instruction. Fields in comments are \
     not listed.";

fn inspection_cursor(
    request: &InspectDocxRequest,
    offset: usize,
) -> Result<String, EditSessionError> {
    let context =
        serde_json::to_vec(&(&request.docx_id, &request.revision, &request.query, offset))
            .map_err(|e| error(EditSessionErrorCode::InvalidRequest, e.to_string()))?;
    Ok(format!("v1:{offset}:{:x}", Sha256::digest(context)))
}
fn validate_reference(reference: &str) -> Result<(), EditSessionError> {
    if serialized_size(&reference)? > MAX_REFERENCE_BYTES {
        return Err(error(
            EditSessionErrorCode::ResourceLimit,
            "Source and destination references must fit 4096 JSON-encoded bytes",
        ));
    }
    Ok(())
}

fn bounded_message(message: &str, bytes: usize) -> &str {
    let mut end = message.len().min(bytes);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    &message[..end]
}

fn error(code: EditSessionErrorCode, message: impl Into<String>) -> EditSessionError {
    EditSessionError::new(code, message)
}
fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, EditSessionError> {
    serde_json::from_value(value)
        .map_err(|e| error(EditSessionErrorCode::InvalidRequest, e.to_string()))
}

/// MCP/tool schemas come from the actual Rust requests, including the core
/// operation enum. A newly added operation cannot disappear from the tool schema.
pub fn tool_catalog() -> Value {
    // Every stated limit is read from the core constant that enforces it.
    let image_limits = format!(
        "at most {MAX_CREATE_IMAGES} images, {} MiB each and {} MiB in total; width at most \
         {MAX_CREATE_IMAGE_WIDTH_TWIPS} twips (1440 per inch), height at most \
         {MAX_CREATE_IMAGE_HEIGHT_TWIPS}, or {MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS} in a new document's header; \
         alt_text at most {MAX_IMAGE_ALT_TEXT_BYTES} UTF-8 bytes",
        MAX_CREATE_IMAGE_BYTES / MIB,
        MAX_CREATE_IMAGE_TOTAL_BYTES / MIB,
    );
    json!([
        {"name":"open_docx","description":format!("Open host-resolved DOCX/DOCM bytes or create a styled document. A new document's title, creator, created, paragraphs and first_page_header go inside create; create.title also inserts the Title paragraph, so do not repeat it. Place host PNG/JPEG refs through create_assets ({image_limits}); never supply image byte arrays. Returns a revision-bound handle: copy its docx_id and revision into later calls. Read its limitations before editing: what this document refuses, or where an edit reaches less than it names; limitations_complete false means a check could not run (see warnings)."),"inputSchema":schema_for!(OpenDocxRequest)},
        {"name":"inspect_docx","description":"Needs the docx_id and revision returned by open_docx; a file path is not a handle. Inspect bounded semantic records or find text at an exact document revision; follow next_cursor until complete. Paragraphs and find records include text_scalar_count, the exact Unicode-scalar length of text for range edits. image_placements reports retained drawing occurrences, their twip edit sizes, floating positions and whether each paragraph is image-only; images is the media-part catalog. sections, notes, bookmarks and fields are typed objects addressed by ordinal and id at this revision.","inputSchema":schema_for!(InspectDocxRequest)},
        {"name":"apply_docx_edits","description":format!("Apply one typed, revision-guarded transaction and independently reopen its retained output. Edits apply in order and each sees the earlier ones: offsets and expected_text in a later edit must match the paragraph as the earlier edits left it. To format all text in a paragraph, use format_text_range with start 0, end copied from inspect_docx text_scalar_count, and expected_text copied verbatim from text; skip empty text. Insert an existing PNG/JPEG with insert_image_from_asset, or swap a picture with replace_image_from_asset: an image-only paragraph's, or any placement's with placement_index ({image_limits}); omit both twip sizes to size an image from its pixels, or a replacement by placement_index to the old picture's width at the new image's shape. set_image_properties resizes or describes any placement, and moves a floating one. set_header_footer_image_from_asset puts a logo at the top of a header or footer, keeping its text. Existing inline-byte insert_image remains compatible. Does not publish a file; read the receipt before saving."),"inputSchema":schema_for!(ApplyDocxEditsRequest)},
        {"name":"verify_docx_edits","description":"Verify retained bytes by independent transaction replay, reusing successful proof only for the unchanged revision; explicitly reports whether rendered-page verification ran.","inputSchema":schema_for!(VerifyDocxEditsRequest)},
        {"name":"save_docx","description":"Publish verified retained bytes through the host's source guard, destination policy and audit.","inputSchema":schema_for!(SaveDocxRequest)}
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct StubHost {
        refuse_draft: bool,
        drafts: Vec<Vec<u8>>,
    }
    impl DocxToolHost for StubHost {
        fn authorize(&mut self, _intent: &DocxToolIntent) -> Result<(), String> {
            Ok(())
        }
        fn resolve_source(&mut self, _reference: &str) -> Result<Vec<u8>, String> {
            Err("no sources in this test".into())
        }
        fn write_output(
            &mut self,
            _intent: &DocxToolIntent,
            _bytes: &[u8],
        ) -> Result<DocxOutputRef, String> {
            Err("no publication in this test".into())
        }
        fn retain_draft(
            &mut self,
            _id: &str,
            _intent: &DocxToolIntent,
            bytes: &[u8],
        ) -> Result<bool, String> {
            if self.refuse_draft {
                return Err("Synthetic draft storage failure".into());
            }
            self.drafts.push(bytes.to_vec());
            Ok(true)
        }
        fn record_trace(&mut self, _trace: &DocxToolTrace) -> Result<(), String> {
            Ok(())
        }
    }

    fn server() -> DocxToolServer<StubHost> {
        DocxToolServer::with_session_id(
            StubHost::default(),
            DocxToolLimits::default(),
            "test-run".into(),
        )
    }

    fn open_doc(server: &mut DocxToolServer<StubHost>) -> (String, DocxRevision) {
        let response = server
            .call(
                "open_docx",
                json!({"create": {"paragraphs": [{"text": "first"}]}}),
            )
            .expect("open the created document");
        let docx_id = response["docx_id"].as_str().unwrap().to_string();
        let revision: DocxRevision = serde_json::from_value(response["revision"].clone()).unwrap();
        (docx_id, revision)
    }

    fn edit(revision: &DocxRevision, text: &str) -> Value {
        json!({
            "transaction": {
                "base_revision": revision,
                "edits": [{"op": "insert_paragraph", "after": null, "text": text, "style": null}],
            }
        })
    }

    fn snapshot(
        server: &DocxToolServer<StubHost>,
        docx_id: &str,
    ) -> (DocxRevision, usize, bool, bool) {
        let entry = &server.documents[docx_id];
        let revision = entry.session.document().unwrap().revision().clone();
        let events = entry.session.events_after(0, 500).events.len();
        let retained_base = entry.retained_base.is_some();
        let last_transaction = entry.session.last_transaction().is_some();
        (revision, events, retained_base, last_transaction)
    }

    #[test]
    fn created_content_is_retained_before_open_and_failure_allocates_no_handle() {
        let mut server = server();
        server.host_mut().refuse_draft = true;
        let request = json!({"create":{"paragraphs":[{"text":"New unsaved content"}]}});
        let failure = server.call("open_docx", request.clone()).unwrap_err();
        assert!(failure.message.contains("no handle was opened"));
        assert!(server.documents.is_empty());
        assert_eq!(server.next_id, 1);
        server.host_mut().refuse_draft = false;
        let response = server.call("open_docx", request).unwrap();
        assert_eq!(response["completion_state"], "created_not_saved");
        assert_eq!(response["recovery_available"], true);
        assert_eq!(server.host().drafts.len(), 1);
        assert!(DocxDocument::open(server.host().drafts[0].clone())
            .unwrap()
            .descriptor()
            .paragraphs
            .iter()
            .any(|p| p.text == "New unsaved content"));
    }
    #[test]
    fn draft_retention_precedes_acknowledgment_and_refusal_leaves_no_edit() {
        let mut server = server();
        let (id, revision) = open_doc(&mut server);
        let before = snapshot(&server, &id);
        let mut request = edit(&revision, "Retained draft");
        request["docx_id"] = json!(id);
        server.host_mut().refuse_draft = true;
        let failure = server
            .call("apply_docx_edits", request.clone())
            .unwrap_err();
        assert!(failure.message.contains("edit was not applied"));
        assert_eq!(snapshot(&server, &id), before);
        assert_eq!(server.host().drafts.len(), 1); // the created base was retained
        server.host_mut().refuse_draft = false;
        let response = server.call("apply_docx_edits", request).unwrap();
        assert_eq!(response["recovery_available"], true);
        assert_eq!(response["completion_state"], "edited_not_saved");
        assert_eq!(server.host().drafts.len(), 2);
        let draft = server.host().drafts.last().unwrap();
        assert_eq!(
            draft.as_slice(),
            server.documents[&id]
                .session
                .document()
                .unwrap()
                .source_bytes()
        );
        assert!(DocxDocument::open(draft.clone())
            .unwrap()
            .descriptor()
            .paragraphs
            .iter()
            .any(|p| p.text == "Retained draft"));
    }
    #[test]
    fn anchor_schema_and_runtime_explain_the_required_kind() {
        let schema = &tool_catalog()[2]["inputSchema"]["definitions"]["DocxAnchor"];
        assert_eq!(schema["properties"]["kind"]["enum"], json!(["docx"]));
        let mut server = server();
        let (id, revision) = open_doc(&mut server);
        let error = server.call("apply_docx_edits", json!({"docx_id":id,"transaction":{
            "base_revision":revision,"edits":[{"op":"set_paragraph_text","anchor":{
                "kind":"paragraph","part":"word/document.xml","paragraph_id":"p1"},"text":"Changed"}]}})).unwrap_err();
        assert!(
            error
                .message
                .contains("Copy the complete anchor from inspect_docx"),
            "{}",
            error.message
        );
    }

    /// An agent edits, copies the new revision from the result, and sends
    /// an anchor it inspected before the edit. The second paragraph's id
    /// now names the third: the anchor's own revision refuses the write.
    #[test]
    fn an_anchor_inspected_before_an_edit_is_refused_after_it() {
        let mut server = server();
        let opened = server
            .call(
                "open_docx",
                json!({"create":{"paragraphs":[{"text":""},{"text":""},{"text":""}]}}),
            )
            .unwrap();
        let inspect = |server: &mut DocxToolServer<StubHost>, revision: &Value| {
            server
                .call(
                    "inspect_docx",
                    json!({"docx_id":opened["docx_id"],"revision":revision,"query":{"kind":"paragraphs"}}),
                )
                .unwrap()["items"]
                .clone()
        };
        let fill = |server: &mut DocxToolServer<StubHost>,
                    revision: &Value,
                    anchor: &Value,
                    text: &str| {
            server.call(
                "apply_docx_edits",
                json!({"docx_id":opened["docx_id"],"transaction":{"base_revision":revision,"edits":[
                    {"op":"insert_text","anchor":anchor,"offset":0,"text":text}]}}),
            )
        };
        let before = inspect(&mut server, &opened["revision"]);
        let read_from = &before[1]["anchor"]["revision"];
        assert_eq!(read_from.as_str().map(str::len), Some(16));
        let edited = fill(
            &mut server,
            &opened["revision"],
            &before[0]["anchor"],
            "One",
        )
        .unwrap();

        let error = fill(
            &mut server,
            &edited["revision"],
            &before[1]["anchor"],
            "Two",
        )
        .unwrap_err();
        assert!(
            error.message.contains("read from another revision"),
            "{}",
            error.message
        );
        let after = inspect(&mut server, &edited["revision"]);
        assert_ne!(&after[1]["anchor"]["revision"], read_from);
        let texts = |items: &Value| -> Vec<String> {
            items
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["text"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(texts(&after), ["One", "", ""]);
        let refilled = fill(&mut server, &edited["revision"], &after[1]["anchor"], "Two").unwrap();
        let last = inspect(&mut server, &refilled["revision"]);
        assert_eq!(texts(&last), ["One", "Two", ""]);
    }

    #[test]
    fn inspected_scalar_count_formats_unicode_paragraph_without_caller_arithmetic() {
        let mut server = server();
        let text = "A😀e\u{301}\u{2011}\u{ad}\tZ\nQ";
        let opened = server
            .call(
                "open_docx",
                json!({"create":{"paragraphs":[
                    {"text":text}, {"text":""}
                ]}}),
            )
            .unwrap();
        let paragraphs = server
            .call(
                "inspect_docx",
                json!({
                    "docx_id":opened["docx_id"], "revision":opened["revision"],
                    "query":{"kind":"paragraphs"}
                }),
            )
            .unwrap();
        let found = server
            .call(
                "inspect_docx",
                json!({
                    "docx_id":opened["docx_id"], "revision":opened["revision"],
                    "query":{"kind":"find","text":"A😀"}
                }),
            )
            .unwrap();
        let paragraph = &paragraphs["items"][0];
        assert_eq!(paragraph["text"], text);
        assert_eq!(paragraph["text_scalar_count"], 10);
        assert_eq!(found["items"][0]["text_scalar_count"], 10);
        assert_eq!(paragraphs["items"][1]["text_scalar_count"], 0);
        let joined: String = paragraph["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| run["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            joined, text,
            "the inspected count uses the edit coordinate text"
        );
        assert_ne!(text.encode_utf16().count(), 10);
        assert_ne!(text.len(), 10);
        let applied = server
            .call(
                "apply_docx_edits",
                json!({
                    "docx_id":opened["docx_id"], "transaction":{
                        "base_revision":opened["revision"], "edits":[{
                            "op":"format_text_range", "anchor":paragraph["anchor"],
                            "start":0, "end":found["items"][0]["text_scalar_count"],
                            "expected_text":found["items"][0]["text"],
                            "format":{"font_family":"Georgia","font_size_half_points":28}
                        }]
                    }
                }),
            )
            .unwrap();
        let result = server
            .call(
                "inspect_docx",
                json!({
                    "docx_id":opened["docx_id"], "revision":applied["revision"],
                    "query":{"kind":"paragraphs"}
                }),
            )
            .unwrap();
        assert_eq!(result["items"][0]["text"], text);
        assert_eq!(result["items"][0]["text_scalar_count"], 10);
        for run in result["items"][0]["runs"].as_array().unwrap() {
            assert_eq!(run["font_family"], "Georgia");
            assert_eq!(run["font_size_half_points"], 28);
        }
        let proof = server
            .call(
                "verify_docx_edits",
                json!({
                    "docx_id":opened["docx_id"], "revision":applied["revision"]
                }),
            )
            .unwrap();
        assert_eq!(proof["semantic_verified"], true);
        let catalog = tool_catalog();
        assert!(catalog[1]["description"]
            .as_str()
            .unwrap()
            .contains("text_scalar_count"));
        assert!(catalog[2]["description"]
            .as_str()
            .unwrap()
            .contains("text_scalar_count"));
    }

    #[test]
    fn replay_proof_is_reused_only_until_the_next_committed_edit() {
        let mut server = server();
        let (id, mut revision) = open_doc(&mut server);
        for text in ["second", "third"] {
            let mut request = edit(&revision, text);
            request["docx_id"] = json!(id);
            let applied = server.call("apply_docx_edits", request).unwrap();
            revision = serde_json::from_value(applied["revision"].clone()).unwrap();
            assert!(!server.documents[&id].replay_verified);
            let request = json!({"docx_id":id,"revision":revision});
            let first = server.call("verify_docx_edits", request.clone()).unwrap();
            assert!(server.documents[&id].replay_verified);
            assert_eq!(
                first,
                server.call("verify_docx_edits", request.clone()).unwrap()
            );
            let failure = server.call("save_docx", request).unwrap_err();
            assert!(
                failure.message.contains("no publication"),
                "the cached proof never bypasses the host's publication policy"
            );
        }
        // Even a cached proof cannot conceal a broken retention invariant.
        server.documents.get_mut(&id).unwrap().retained_base = None;
        assert_eq!(
            server
                .call(
                    "verify_docx_edits",
                    json!({"docx_id":id,"revision":revision})
                )
                .unwrap_err()
                .code,
            EditSessionErrorCode::VerificationFailed
        );
    }

    #[test]
    fn a_retained_byte_refusal_leaves_no_trace() {
        let mut server = server();
        let (docx_id, revision) = open_doc(&mut server);
        // One successful edit establishes history, an event, and a pinned base.
        let response = server
            .call("apply_docx_edits", {
                let mut request = edit(&revision, "second");
                request["docx_id"] = json!(docx_id);
                request
            })
            .expect("first edit applies");
        let revision: DocxRevision = serde_json::from_value(response["revision"].clone()).unwrap();
        let before = snapshot(&server, &docx_id);
        assert!(before.2, "the first edit pins its pre-edit base");
        // Shrink the budget to exactly what is retained now: the next apply's
        // projection (current bytes + new base + output + metadata) cannot fit.
        server.limits.max_retained_bytes = server.retained_bytes();
        let error = server
            .call("apply_docx_edits", {
                let mut request = edit(&revision, "third");
                request["docx_id"] = json!(docx_id);
                request
            })
            .expect_err("the retained-byte budget must refuse");
        assert_eq!(error.code, EditSessionErrorCode::ResourceLimit);
        let after = snapshot(&server, &docx_id);
        assert_eq!(before, after, "a refused apply leaves no trace");
        assert!(
            server.documents[&docx_id].session.can_undo(),
            "history from the first edit survives the refusal"
        );
    }

    #[test]
    fn apply_without_a_base_revision_is_refused() {
        // The agent path requires the staleness guard outright: an unguarded
        // transaction is refused before authorization, apply, or retention,
        // so no edit can land with receipt.base_revision_guarded == false.
        let mut server = server();
        let (docx_id, _revision) = open_doc(&mut server);
        let before = snapshot(&server, &docx_id);
        let error = server
            .call(
                "apply_docx_edits",
                json!({
                    "docx_id": docx_id,
                    "transaction": {
                        "edits": [{"op": "insert_paragraph", "after": null, "text": "unguarded", "style": null}],
                    }
                }),
            )
            .expect_err("apply without base_revision must be refused");
        assert_eq!(error.code, EditSessionErrorCode::InvalidRequest);
        let after = snapshot(&server, &docx_id);
        assert_eq!(before, after, "a refused apply leaves no trace");
    }

    #[test]
    fn malformed_revision_is_invalid_not_stale_and_never_mutates() {
        let mut server = server();
        let (docx_id, revision) = open_doc(&mut server);
        let before = snapshot(&server, &docx_id);
        for hash in [
            format!("{}}},", revision.content_hash),
            "g".repeat(64),
            String::new(),
        ] {
            let mut invalid = revision.clone();
            invalid.content_hash = hash;
            for tool in ["inspect_docx", "save_docx"] {
                let mut request = json!({"docx_id":docx_id, "revision":invalid});
                if tool == "inspect_docx" {
                    request["query"] = json!({"kind":"structure"});
                }
                assert_eq!(
                    server.intent_for(tool, &request).unwrap_err().code,
                    EditSessionErrorCode::InvalidRequest
                );
                let error = server.call(tool, request).unwrap_err();
                assert_eq!(error.code, EditSessionErrorCode::InvalidRequest);
                assert!(error.message.contains("64 hexadecimal"));
            }
            assert_eq!(snapshot(&server, &docx_id), before);
        }
        let mut stale = revision.clone();
        stale.content_hash = if stale.content_hash == "0".repeat(64) {
            "1".repeat(64)
        } else {
            "0".repeat(64)
        };
        let failure = server.entry(&docx_id, &stale).err().unwrap();
        assert_eq!(failure.code, EditSessionErrorCode::StaleRevision);
        assert!(failure
            .message
            .contains("latest successful apply_docx_edits result"));
        server
            .call(
                "inspect_docx",
                json!({"docx_id":docx_id, "revision":revision, "query":{"kind":"structure"}}),
            )
            .unwrap();
        assert_eq!(snapshot(&server, &docx_id), before);
    }

    #[test]
    fn a_result_byte_refusal_leaves_no_trace() {
        let mut server = server();
        let (docx_id, revision) = open_doc(&mut server);
        let response = server
            .call("apply_docx_edits", {
                let mut request = edit(&revision, "second");
                request["docx_id"] = json!(docx_id);
                request
            })
            .expect("first edit applies");
        let revision: DocxRevision = serde_json::from_value(response["revision"].clone()).unwrap();
        let before = snapshot(&server, &docx_id);
        // Any non-empty response exceeds a 2048-byte result budget once the
        // audit annotation reserve is subtracted.
        server.limits.max_result_bytes = 2048;
        let error = server
            .call("apply_docx_edits", {
                let mut request = edit(&revision, "third");
                request["docx_id"] = json!(docx_id);
                request
            })
            .expect_err("the result-byte budget must refuse");
        assert_eq!(error.code, EditSessionErrorCode::ResourceLimit);
        let after = snapshot(&server, &docx_id);
        assert_eq!(before, after, "a refused apply leaves no trace");
    }
}
