//! Five canonical, revision-bound GlassSlides tools. Source resolution,
//! authorization, publication and audit are host capabilities injected
//! through [`SlidesToolHost`]; the crate has no filesystem or network access.
//! [`McpSession`] serves the same tools over a transport-neutral MCP
//! JSON-RPC lifecycle.
//!
//! An internal adapter, not published. Native PowerPoint rendering is
//! unverified: the `render` inspection draws GlassSlides' own preview, and
//! verification replays an edit through the core, never PowerPoint.
use std::{cell::Cell, collections::BTreeMap};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use glassslides_core::*;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

mod assets;
mod mcp;
pub use assets::{
    SlidesAssetOperation, SlidesToolOperation, SlidesToolTransaction, MAX_TRANSACTION_ASSET_BYTES,
};
pub use mcp::McpSession;

pub const TOOL_NAMES: [&str; 5] = [
    "open_pptx",
    "inspect_pptx",
    "apply_pptx_edits",
    "verify_pptx_edits",
    "save_pptx",
];
pub const CONTRACT_VERSION: u32 = 1;
/// Maximum JSON-encoded length of host source, asset, destination and
/// published references.
pub const MAX_REFERENCE_BYTES: usize = 4096;
/// Most records one inspection page returns.
pub const MAX_INSPECT_LIMIT: usize = 100;
/// Every result keeps this much of the result budget free for the bounded
/// audit-failure annotation `call` may add after a mutation.
const AUDIT_RESERVE_BYTES: usize = 2048;
/// An inspection page keeps this much of the result budget for its envelope.
const ENVELOPE_RESERVE_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenPptxRequest {
    /// A host-resolved reference, never a path this crate interprets.
    #[serde(default)]
    pub source: Option<String>,
    /// A new deck from the bundled template.
    #[serde(default)]
    pub create: Option<PptxCreateContent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PptxCreateContent {
    pub slides: Vec<SlidesCreateSlide>,
}

impl OpenPptxRequest {
    fn intent(&self) -> Result<SlidesToolIntent, EditSessionError> {
        if self.source.is_some() == self.create.is_some() {
            return Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Provide exactly one of source or create",
            ));
        }
        if let Some(source) = &self.source {
            validate_reference(source)?;
        }
        Ok(SlidesToolIntent {
            action: SlidesToolAction::Open,
            source: self.source.clone(),
            asset_sources: Vec::new(),
            source_revision: None,
            destination: None,
            format: None,
        })
    }
}

/// What one inspection reads. Slide parts and anchors come from earlier
/// `slides` or `shapes` pages of the same revision. Kinds without fields are
/// empty structs, so an unknown field refuses as it does for the others.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PptxQuery {
    /// One record: the slide size in points, slide count, package format,
    /// macros, capabilities, limits and deck warnings.
    Deck {},
    /// One record per slide in presentation order: its part, title, layout,
    /// notes part, object and comment counts, and warnings.
    Slides {},
    /// The objects of one slide, bottom first, with their anchors, plain
    /// text, geometry, a table's size and a chart's data. Text formatting is
    /// left out, a table's cells are read with `table`, and a group's or
    /// chart's read-only members are summarized as `member_count`; a
    /// group's member text is in `retained_text`.
    Shapes { slide_part: String },
    /// One table's cells, row by row, a record each: the zero-based `row`
    /// and `column` that `set_table_cell_text` takes, the cell's text, and
    /// whether that edit can rewrite it.
    Table { anchor: SlidesAnchor },
    /// Slide objects, table cells and retained text holding `text`,
    /// compared case-insensitively.
    Find { text: String },
    /// The layout parts `insert_slide` and `set_layout` take, with their
    /// placeholder slots.
    Layouts {},
    /// Speaker notes: every slide's, or one slide's.
    Notes {
        #[serde(default)]
        slide_part: Option<String>,
    },
    /// Objects kept byte-identical that GlassSlides neither previews nor
    /// edits (`retained_opaque`), with the reason for each.
    Unmappable {},
    /// GlassSlides' own preview of every slide, or of one: each text
    /// object's measured fit and the faces it was measured with, and, when
    /// `png_width` is given, the slide as a PNG that many pixels wide. It is
    /// not PowerPoint's rendering.
    Render {
        #[serde(default)]
        slide_part: Option<String>,
        #[serde(default)]
        png_width: Option<u32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectPptxRequest {
    pub pptx_id: String,
    pub revision: SlidesRevision,
    pub query: PptxQuery,
    /// Omit for the first page; otherwise pass next_cursor verbatim. It is
    /// bound to this handle, revision and complete query, not to `limit`.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Most records this page returns; the result byte budget can end a
    /// page sooner.
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = "MAX_INSPECT_LIMIT"))]
    pub limit: usize,
}

fn default_limit() -> usize {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPptxEditsRequest {
    pub pptx_id: String,
    pub transaction: SlidesToolTransaction,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyPptxEditsRequest {
    pub pptx_id: String,
    pub revision: SlidesRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavePptxRequest {
    pub pptx_id: String,
    pub revision: SlidesRevision,
    /// Omit to let the host choose its normal versioned destination.
    #[serde(default)]
    pub destination: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesToolAction {
    Open,
    Inspect,
    Apply,
    Verify,
    Save,
}

/// What a tool call will read or publish, for the host to authorize first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlidesToolIntent {
    pub action: SlidesToolAction,
    /// The handle's source reference; `None` for a created deck.
    pub source: Option<String>,
    /// Every picture reference an apply reads; hosts authorize these before
    /// any is resolved.
    #[serde(default)]
    pub asset_sources: Vec<String>,
    /// The revision `source` held when it was opened, for the host's
    /// changed-source guard.
    pub source_revision: Option<SlidesRevision>,
    pub destination: Option<String>,
    /// On save, the format the package declares. A host names the output
    /// with its extension: PowerPoint refuses a file whose extension
    /// disagrees with its content type.
    pub format: Option<SlidesFormat>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlidesOutputRef {
    pub reference: String,
    pub revision: SlidesRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlidesToolTrace {
    pub contract_version: u32,
    pub tool: String,
    pub request: Value,
    pub result: Value,
}

/// A host authorizes before any source or asset is resolved or any byte is
/// published. On save it must check `source_revision` against the source,
/// apply its destination and version policy, and name the output with
/// `format`'s extension. Published references must fit
/// [`MAX_REFERENCE_BYTES`]. Hosts own trace retention.
pub trait SlidesToolHost {
    fn authorize(&mut self, intent: &SlidesToolIntent) -> Result<(), String>;
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String>;
    /// Read one authorized PNG or JPEG of at most `max_bytes`, refusing a
    /// larger file before loading it. The default refuses every asset.
    fn resolve_asset(&mut self, _reference: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
        Err("This host does not provide picture assets".into())
    }
    /// Retain these exact edited bytes in private recovery storage before the
    /// edit is acknowledged. Return true only once both bytes and a discoverable
    /// recovery receipt are durable. This does not publish or save the deck.
    /// A failure refuses the edit; hosts without recovery return false.
    fn retain_draft(
        &mut self,
        _pptx_id: &str,
        _intent: &SlidesToolIntent,
        _bytes: &[u8],
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn write_output(
        &mut self,
        intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<SlidesOutputRef, String>;
    fn record_trace(&mut self, trace: &SlidesToolTrace) -> Result<(), String>;
}

#[derive(Debug, Clone)]
pub struct SlidesToolLimits {
    pub max_documents: usize,
    /// Retained bytes across every open handle: each live revision and the
    /// one pre-edit snapshot kept for replay, with the transaction and
    /// receipt behind it, as the session accounts them.
    pub max_retained_bytes: usize,
    pub max_result_bytes: usize,
    pub max_request_bytes: usize,
    /// At most the core's own bound, `max_transaction_operations`.
    pub max_operations: usize,
}

impl Default for SlidesToolLimits {
    fn default() -> Self {
        Self {
            max_documents: 16,
            max_retained_bytes: 512 * 1024 * 1024,
            max_result_bytes: 64 * 1024,
            max_request_bytes: 2 * 1024 * 1024,
            max_operations: RESOURCE_LIMITS.max_transaction_operations,
        }
    }
}

/// One open deck. The session owns every retained edit state: the live
/// revision, the pre-edit snapshot the last transaction applied to (its one
/// history frame), and that transaction and receipt, so verify and save
/// replay without a second copy.
struct OpenDeck {
    session: SlidesSession,
    source: Option<String>,
    source_revision: Option<SlidesRevision>,
    /// Successful replay, bound to the immutable base, transaction and
    /// output. Authorization and publication guards still run every time.
    verified_replay: Cell<Option<[u8; 32]>>,
}

impl OpenDeck {
    fn document(&self) -> Result<&SlidesDocument, EditSessionError> {
        self.session.document()
    }

    /// The pinned pre-edit snapshot and the transaction applied to it. They
    /// commit together, so finding one without the other is an error, not a
    /// missing replay: skipping replay would publish an unreplayed edit.
    fn replay(&self) -> Result<Option<(&SlidesDocument, &SlidesTransaction)>, EditSessionError> {
        match (
            self.session.previous_document(),
            self.session.last_transaction(),
        ) {
            (Some(base), Some(transaction)) => Ok(Some((base, transaction))),
            (None, None) => Ok(None),
            _ => Err(error(
                EditSessionErrorCode::VerificationFailed,
                "This handle's pre-edit snapshot and last transaction disagree; open the deck again",
            )),
        }
    }

    /// Replay the last transaction on its pinned base, if there is one, and
    /// require the live bytes.
    fn verify(&self) -> Result<Option<SlidesEditReceipt>, EditSessionError> {
        self.replay()?
            .map(|(base, transaction)| {
                let key: [u8; 32] = Sha256::digest(
                    serde_json::to_vec(&(
                        base.revision(),
                        transaction,
                        self.document()?.revision(),
                    ))
                    .map_err(|failure| {
                        error(
                            EditSessionErrorCode::VerificationFailed,
                            failure.to_string(),
                        )
                    })?,
                )
                .into();
                if self.verified_replay.get() == Some(key) {
                    return self.session.last_receipt().cloned().ok_or_else(|| {
                        error(
                            EditSessionErrorCode::VerificationFailed,
                            "The verified transaction has no retained receipt",
                        )
                    });
                }
                let receipt = verify_slides_transaction(
                    base.source_bytes().to_vec(),
                    transaction,
                    self.document()?.source_bytes(),
                )?;
                if !receipt.verification.passed {
                    return Err(error(
                        EditSessionErrorCode::VerificationFailed,
                        receipt.verification.checks.join("; "),
                    ));
                }
                self.verified_replay.set(Some(key));
                Ok(receipt)
            })
            .transpose()
    }
}

pub struct SlidesToolServer<H: SlidesToolHost> {
    host: H,
    decks: BTreeMap<String, OpenDeck>,
    next_id: u64,
    session_id: String,
    limits: SlidesToolLimits,
}

impl<H: SlidesToolHost> SlidesToolServer<H> {
    /// A server whose handles are namespaced by a fresh session id.
    pub fn new(host: H, limits: SlidesToolLimits) -> Self {
        use std::hash::BuildHasher;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_SESSION: AtomicU64 = AtomicU64::new(0);
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        // RandomState's keys come from the OS once per process, so two
        // processes starting in the same nanosecond still differ.
        let salt = std::collections::hash_map::RandomState::new().hash_one(sequence);
        Self::with_session_id(host, limits, format!("{time:x}-{salt:x}-{sequence:x}"))
    }

    /// A host may namespace handles with its unique run id. Reuse one only
    /// to replay that same run in isolation.
    pub fn with_session_id(host: H, limits: SlidesToolLimits, session_id: String) -> Self {
        Self {
            host,
            decks: BTreeMap::new(),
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
        self.decks.remove(id).is_some()
    }

    /// The source, asset and output references a call would touch, for a
    /// host's policy check before executing it. Reads retained state only:
    /// no IO, no authorization.
    pub fn intent_for(
        &self,
        tool: &str,
        request: &Value,
    ) -> Result<SlidesToolIntent, EditSessionError> {
        match tool {
            "open_pptx" => parse::<OpenPptxRequest>(request.clone())?.intent(),
            "inspect_pptx" => {
                let request: InspectPptxRequest = parse(request.clone())?;
                let deck = self.deck(&request.pptx_id, &request.revision)?;
                Ok(Self::intent(deck, SlidesToolAction::Inspect))
            }
            "apply_pptx_edits" => {
                let request: ApplyPptxEditsRequest = parse(request.clone())?;
                let deck = self.deck(&request.pptx_id, &request.transaction.base_revision)?;
                let mut intent = Self::intent(deck, SlidesToolAction::Apply);
                intent.asset_sources = request.transaction.asset_sources()?;
                Ok(intent)
            }
            "verify_pptx_edits" => {
                let request: VerifyPptxEditsRequest = parse(request.clone())?;
                let deck = self.deck(&request.pptx_id, &request.revision)?;
                Ok(Self::intent(deck, SlidesToolAction::Verify))
            }
            "save_pptx" => {
                let request: SavePptxRequest = parse(request.clone())?;
                let deck = self.deck(&request.pptx_id, &request.revision)?;
                Self::save_intent(deck, request.destination)
            }
            _ => Err(unknown_tool()),
        }
    }

    pub fn call(&mut self, tool: &str, request: Value) -> Result<Value, EditSessionError> {
        if serialized_size(&request)? > self.limits.max_request_bytes {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                format!(
                    "The request exceeds this host's {}-byte budget",
                    self.limits.max_request_bytes
                ),
            ));
        }
        let response = match tool {
            "open_pptx" => parse(request.clone()).and_then(|r| self.open(r)),
            "inspect_pptx" => parse(request.clone()).and_then(|r| self.inspect(r)),
            "apply_pptx_edits" => parse(request.clone()).and_then(|r| self.apply(r)),
            "verify_pptx_edits" => parse(request.clone()).and_then(|r| self.verify(r)),
            "save_pptx" => parse(request.clone()).and_then(|r| self.save(r)),
            _ => Err(unknown_tool()),
        };
        let trace = SlidesToolTrace {
            contract_version: CONTRACT_VERSION,
            tool: tool.into(),
            request,
            result: match &response {
                Ok(value) => value.clone(),
                Err(failure) => json!({"error": failure}),
            },
        };
        if let Err(failure) = self.host.record_trace(&trace) {
            // A save has already published: keep its output reference so a
            // caller can recover instead of publishing a duplicate.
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

    fn retained_bytes(&self) -> usize {
        self.decks.values().fold(0, |total, deck| {
            total.saturating_add(deck.session.retained_bytes())
        })
    }

    /// The handle, on the requested revision: a malformed hash is an
    /// invalid request, an old one a stale revision.
    fn deck(&self, id: &str, revision: &SlidesRevision) -> Result<&OpenDeck, EditSessionError> {
        check_revision_hash(revision)?;
        let deck = self.decks.get(id).ok_or_else(unknown_pptx_id)?;
        if deck.document()?.revision() != revision {
            return Err(error(
                EditSessionErrorCode::StaleRevision,
                "The revision changed; this call made no changes. Copy the revision from the latest successful apply_pptx_edits result for this same pptx_id (or its open result if unedited), then call inspect_pptx and re-read anchors before composing another edit. Do not reuse the stale revision or reopen the source, which would omit unsaved edits.",
            ));
        }
        Ok(deck)
    }

    fn intent(deck: &OpenDeck, action: SlidesToolAction) -> SlidesToolIntent {
        SlidesToolIntent {
            action,
            source: deck.source.clone(),
            asset_sources: Vec::new(),
            source_revision: deck.source_revision.clone(),
            destination: None,
            format: None,
        }
    }

    fn save_intent(
        deck: &OpenDeck,
        destination: Option<String>,
    ) -> Result<SlidesToolIntent, EditSessionError> {
        if let Some(destination) = &destination {
            validate_reference(destination)?;
        }
        let format = deck.document()?.format().ok_or_else(|| {
            error(
                EditSessionErrorCode::EditRefused,
                "The package declares no .pptx, .pptm or .potx presentation content type, so no file extension would open it",
            )
        })?;
        Ok(SlidesToolIntent {
            destination,
            format: Some(format),
            ..Self::intent(deck, SlidesToolAction::Save)
        })
    }

    fn authorize(&mut self, intent: &SlidesToolIntent) -> Result<(), EditSessionError> {
        self.host
            .authorize(intent)
            .map_err(|message| error(EditSessionErrorCode::EditRefused, message))
    }

    fn open(&mut self, request: OpenPptxRequest) -> Result<Value, EditSessionError> {
        let intent = request.intent()?;
        if self.decks.len() >= self.limits.max_documents {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                "This session reached its deck limit; start a new session or ask the host to close a handle",
            ));
        }
        self.authorize(&intent)?;
        let document = match (&request.source, request.create) {
            (Some(reference), _) => SlidesDocument::open(
                self.host
                    .resolve_source(reference)
                    .map_err(|message| error(EditSessionErrorCode::InvalidDocument, message))?,
            ),
            (None, Some(create)) => SlidesDocument::create(&create.slides),
            (None, None) => unreachable!("intent requires exactly one"),
        }?;
        // One history frame: these tools expose no undo, and replay needs
        // exactly the snapshot before the live revision.
        let session = SlidesSession::new(
            document,
            SlidesSessionLimits {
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
                "Opening this deck exceeds the retained-byte budget",
            ));
        }
        // Hash the namespace so a long host run id cannot grow every result.
        // It separates identities; it is not an authorization token.
        let namespace = format!("{:x}", Sha256::digest(self.session_id.as_bytes()));
        let id = format!("pptx-{}-{}", &namespace[..24], self.next_id);
        let next_id = self.next_id.checked_add(1).ok_or_else(|| {
            error(
                EditSessionErrorCode::ResourceLimit,
                "Deck handle space exhausted",
            )
        })?;
        let document = session.document()?;
        let response = json!({
            "contract_version": CONTRACT_VERSION,
            "pptx_id": id,
            "revision": document.revision(),
            "deck": deck_record(document),
            "complete": true,
            "warnings": [UNVERIFIED_RENDERING],
        });
        self.check_result(&response)?;
        let source_revision = request.source.as_ref().map(|_| document.revision().clone());
        self.next_id = next_id;
        self.decks.insert(
            id,
            OpenDeck {
                session,
                source: request.source,
                source_revision,
                verified_replay: Cell::new(None),
            },
        );
        Ok(response)
    }

    fn inspect(&mut self, request: InspectPptxRequest) -> Result<Value, EditSessionError> {
        if !(1..=MAX_INSPECT_LIMIT).contains(&request.limit) {
            return Err(error(
                EditSessionErrorCode::InvalidRequest,
                format!("limit must be from 1 to {MAX_INSPECT_LIMIT}"),
            ));
        }
        let intent = Self::intent(
            self.deck(&request.pptx_id, &request.revision)?,
            SlidesToolAction::Inspect,
        );
        self.authorize(&intent)?;
        let document = self.deck(&request.pptx_id, &request.revision)?.document()?;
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
                    return Err(error(
                        EditSessionErrorCode::InvalidRequest,
                        "Inspection cursor belongs to a different handle, revision or query; start this query without a cursor",
                    ));
                }
                offset
            }
        };
        let page = query_records(document, &request.query, offset)?;
        if offset > page.total {
            return Err(error(
                EditSessionErrorCode::InvalidRequest,
                "Inspection cursor is outside this result set",
            ));
        }
        let record_budget = self
            .limits
            .max_result_bytes
            .saturating_sub(ENVELOPE_RESERVE_BYTES);
        let mut items = Vec::new();
        let mut bytes = 0usize;
        for record in page.records.take(request.limit) {
            let mut record = record?;
            let mut size = serialized_size(&record)?;
            if size > record_budget {
                // Left out rather than refused, so paging moves past it.
                record = omitted_record(&record, size, record_budget, &request.query);
                size = serialized_size(&record)?;
            }
            if bytes.saturating_add(size) > record_budget {
                if items.is_empty() {
                    return Err(error(
                        EditSessionErrorCode::ResourceLimit,
                        format!(
                            "This host's {record_budget}-byte page budget cannot hold one record"
                        ),
                    ));
                }
                break;
            }
            bytes += size;
            items.push(record);
        }
        let next = offset + items.len();
        let next_cursor = (next < page.total)
            .then(|| inspection_cursor(&request, next))
            .transpose()?;
        let result = json!({
            "contract_version": CONTRACT_VERSION,
            "pptx_id": request.pptx_id,
            "revision": request.revision,
            "items": items,
            "total": page.total,
            "complete": next == page.total && !page.truncated,
            "next_cursor": next_cursor,
            "warnings": page.warnings,
        });
        self.check_result(&result)?;
        Ok(result)
    }

    fn apply(&mut self, request: ApplyPptxEditsRequest) -> Result<Value, EditSessionError> {
        let operations = request.transaction.edits.len();
        if operations > self.limits.max_operations {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                format!(
                    "The transaction has {operations} edits; this host accepts at most {}",
                    self.limits.max_operations
                ),
            ));
        }
        let base_revision = request.transaction.base_revision.clone();
        let mut intent = Self::intent(
            self.deck(&request.pptx_id, &base_revision)?,
            SlidesToolAction::Apply,
        );
        intent.asset_sources = request.transaction.asset_sources()?;
        self.authorize(&intent)?;
        let (transaction, edit_assets) = request.transaction.hydrate(&mut self.host)?;
        // Budget inputs, read before the handle is borrowed mutably below.
        let max_retained = self.limits.max_retained_bytes;
        let max_result = self.limits.max_result_bytes;
        let total_before = self.retained_bytes();
        let pptx_id = request.pptx_id;
        self.deck(&pptx_id, &base_revision)?;
        let host = &mut self.host;
        let deck = self.decks.get_mut(&pptx_id).ok_or_else(unknown_pptx_id)?;
        let mut response = None;
        // Both budgets are checked inside `apply_if`, before the commit: a
        // refusal leaves the deck, its history and its events as they were.
        deck.session.apply_if(&transaction, |output, receipt| {
            // The live revision becomes the history frame and the output the
            // live revision; the frame it replaces can only shrink this.
            let projected = total_before
                .saturating_add(output.byte_len())
                .saturating_add(serialized_size(&transaction)?)
                .saturating_add(serialized_size(receipt)?);
            if projected > max_retained {
                return Err(error(
                    EditSessionErrorCode::ResourceLimit,
                    "The edited deck exceeds the retained-byte budget",
                ));
            }
            let mut result = json!({
                "contract_version": CONTRACT_VERSION,
                "pptx_id": pptx_id,
                "revision": receipt.output_revision,
                "receipt": receipt_summary(receipt),
                "edit_assets": edit_assets,
                "complete": true,
                "completion_state": "edited_not_saved",
                "recovery_available": false,
                "warnings": [UNVERIFIED_RENDERING],
            });
            // Budget false (one byte longer than true) before any persistence.
            check_result_size(max_result, &result)?;
            let retained = host
                .retain_draft(&pptx_id, &intent, output.source_bytes())
                .map_err(|message| error(EditSessionErrorCode::EditRefused, message))?;
            result["recovery_available"] = json!(retained);
            response = Some(result);
            Ok(())
        })?;
        Ok(response.expect("an admitted apply built its result"))
    }

    fn verify(&mut self, request: VerifyPptxEditsRequest) -> Result<Value, EditSessionError> {
        let intent = Self::intent(
            self.deck(&request.pptx_id, &request.revision)?,
            SlidesToolAction::Verify,
        );
        self.authorize(&intent)?;
        let deck = self.deck(&request.pptx_id, &request.revision)?;
        // Independent replay: the pinned pre-edit snapshot plus the retained
        // transaction must reproduce the live bytes. Without an edit, the
        // live bytes must reopen.
        let receipt = match deck.verify()? {
            Some(receipt) => Some(receipt_summary(&receipt)),
            None => {
                SlidesDocument::open(deck.document()?.source_bytes().to_vec()).map_err(
                    |failure| error(EditSessionErrorCode::VerificationFailed, failure.message),
                )?;
                None
            }
        };
        let result = json!({
            "contract_version": CONTRACT_VERSION,
            "pptx_id": request.pptx_id,
            "revision": request.revision,
            "semantic_verified": true,
            "rendered_verified": false,
            "receipt": receipt,
            "complete": true,
            "warnings": ["No renderer compared the slides: nothing here opens the deck in PowerPoint. inspect_pptx's render kind shows GlassSlides' own preview and text fit."],
        });
        self.check_result(&result)?;
        Ok(result)
    }

    fn save(&mut self, request: SavePptxRequest) -> Result<Value, EditSessionError> {
        let intent = Self::save_intent(
            self.deck(&request.pptx_id, &request.revision)?,
            request.destination,
        )?;
        self.authorize(&intent)?;
        let deck = self.deck(&request.pptx_id, &request.revision)?;
        // Replay before publishing: the bytes published are the bytes the
        // pinned base and transaction reproduce.
        deck.verify()?;
        let bytes = deck.document()?.source_bytes().to_vec();
        let preservation = deck
            .session
            .last_receipt()
            .map(|receipt| receipt.preservation.clone());
        // Room for the envelope and the host's output reference.
        let reserved = serialized_size(&preservation)?
            .saturating_add(MAX_REFERENCE_BYTES)
            .saturating_add(ENVELOPE_RESERVE_BYTES)
            .saturating_add(AUDIT_RESERVE_BYTES);
        if reserved > self.limits.max_result_bytes {
            return Err(error(
                EditSessionErrorCode::ResourceLimit,
                "The preservation report exceeds the result budget; nothing was published",
            ));
        }
        let output = self
            .host
            .write_output(&intent, &bytes)
            .map_err(|message| error(EditSessionErrorCode::EditRefused, message))?;
        if output.revision != request.revision {
            return Err(error(
                EditSessionErrorCode::VerificationFailed,
                format!(
                    "The host published {} but reported a different content revision",
                    bounded_message(&output.reference, MAX_REFERENCE_BYTES)
                ),
            ));
        }
        Ok(json!({
            "contract_version": CONTRACT_VERSION,
            "pptx_id": request.pptx_id,
            "revision": request.revision,
            "output": output,
            "format": intent.format,
            "preservation": preservation,
            "complete": true,
            "completion_state": "saved",
            "warnings": [UNVERIFIED_RENDERING],
        }))
    }

    fn check_result(&self, value: &Value) -> Result<(), EditSessionError> {
        check_result_size(self.limits.max_result_bytes, value)
    }
}

const UNVERIFIED_RENDERING: &str =
    "Native PowerPoint rendering is unverified; GlassSlides checks its own retained package and preview.";

/// One inspection's records from the cursor's offset on, produced lazily
/// and skipped before they are built, so a page renders only the slides it
/// returns.
struct QueryPage<'a> {
    total: usize,
    /// More matches exist than the query reports (a capped search).
    truncated: bool,
    warnings: Vec<String>,
    records: Box<dyn Iterator<Item = Result<Value, EditSessionError>> + 'a>,
}

fn query_records<'a>(
    document: &'a SlidesDocument,
    query: &'a PptxQuery,
    offset: usize,
) -> Result<QueryPage<'a>, EditSessionError> {
    let descriptor = document.descriptor();
    let slides = &descriptor.slides;
    let page = |total: usize, records: Box<dyn Iterator<Item = Value> + 'a>| QueryPage {
        total,
        truncated: false,
        warnings: Vec::new(),
        records: Box::new(records.map(Ok)),
    };
    Ok(match query {
        PptxQuery::Deck {} => page(
            1,
            Box::new(std::iter::once(deck_record(document)).skip(offset)),
        ),
        PptxQuery::Slides {} => page(
            slides.len(),
            Box::new(
                slides
                    .iter()
                    .enumerate()
                    .skip(offset)
                    .map(|(index, slide)| {
                        json!({
                            "slide_index": index,
                            "part": slide.part,
                            "title": slide.title,
                            "layout_part": slide.layout_part,
                            "notes_part": slide.notes_part,
                            "shape_count": slide.shapes.len(),
                            "comment_count": slide.comments.len(),
                            "warnings": slide.warnings,
                        })
                    }),
            ),
        ),
        PptxQuery::Shapes { slide_part } => {
            let (_, slide) = find_slide(slides, slide_part)?;
            page(
                slide.shapes.len(),
                Box::new(slide.shapes.iter().skip(offset).map(shape_record)),
            )
        }
        PptxQuery::Table { anchor } => {
            let (_, slide) = find_slide(slides, &anchor.part)?;
            let table = slide
                .shapes
                .iter()
                .find(|shape| &shape.anchor == anchor)
                .and_then(|shape| shape.table.as_ref())
                .ok_or_else(|| {
                    error(
                        EditSessionErrorCode::InvalidRequest,
                        "anchor names no readable table in this revision; inspect shapes for table anchors",
                    )
                })?;
            let cells: Vec<_> = table
                .rows
                .iter()
                .enumerate()
                .flat_map(|(row, cells)| {
                    cells
                        .cells
                        .iter()
                        .enumerate()
                        .map(move |(column, cell)| (row, column, cell))
                })
                .collect();
            page(
                cells.len(),
                Box::new(cells.into_iter().skip(offset).map(|(row, column, cell)| {
                    json!({
                        "row": row,
                        "column": column,
                        "text": cell.text(),
                        "merged": cell.merged,
                        "grid_span": cell.grid_span,
                        "row_span": cell.row_span,
                        "editable_text": cell.editable_text,
                    })
                })),
            )
        }
        PptxQuery::Find { text } => {
            if text.trim().is_empty() {
                return Err(error(
                    EditSessionErrorCode::InvalidRequest,
                    "Search text cannot be blank",
                ));
            }
            let cap = RESOURCE_LIMITS.max_search_hits;
            let hits = document.search(text, cap);
            let truncated = hits.len() >= cap;
            QueryPage {
                total: hits.len(),
                truncated,
                warnings: truncated
                    .then(|| {
                        format!(
                            "Search stops at {cap} hits; search for narrower text to see the rest"
                        )
                    })
                    .into_iter()
                    .collect(),
                records: Box::new(hits.into_iter().skip(offset).map(|hit| Ok(json!(hit)))),
            }
        }
        PptxQuery::Layouts {} => page(
            descriptor.layouts.len(),
            Box::new(
                descriptor
                    .layouts
                    .iter()
                    .skip(offset)
                    .map(|layout| json!(layout)),
            ),
        ),
        PptxQuery::Notes { slide_part } => {
            let selected = select_slides(slides, slide_part.as_deref())?;
            page(
                selected.len(),
                Box::new(selected.into_iter().skip(offset).map(|(index, slide)| {
                    json!({
                        "slide_index": index,
                        "part": slide.part,
                        "notes_part": slide.notes_part,
                        "notes_editable": slide.notes_editable,
                        "notes": slide.notes,
                    })
                })),
            )
        }
        PptxQuery::Unmappable {} => {
            let opaque: Vec<_> = slides
                .iter()
                .enumerate()
                .flat_map(|(index, slide)| {
                    slide
                        .shapes
                        .iter()
                        .filter(|shape| shape.opaque_kind.is_some())
                        .map(move |shape| (index, shape))
                })
                .collect();
            page(
                opaque.len(),
                Box::new(opaque.into_iter().skip(offset).map(|(index, shape)| {
                    json!({
                        "slide_index": index,
                        "anchor": shape.anchor,
                        "name": shape.name,
                        "opaque_kind": shape.opaque_kind,
                        "rect": shape.rect,
                        "geometry_editable": shape.geometry_editable,
                        "warnings": shape.warnings,
                    })
                })),
            )
        }
        PptxQuery::Render {
            slide_part,
            png_width,
        } => {
            if let Some(width) = png_width {
                let (min, max) = (
                    RESOURCE_LIMITS.min_render_width,
                    RESOURCE_LIMITS.max_render_width,
                );
                if !(min..=max).contains(width) {
                    return Err(error(
                        EditSessionErrorCode::InvalidRequest,
                        format!("png_width must be from {min} to {max} pixels"),
                    ));
                }
            }
            let selected = select_slides(slides, slide_part.as_deref())?;
            QueryPage {
                total: selected.len(),
                truncated: false,
                warnings: vec![
                    "This is GlassSlides' own preview, not PowerPoint's rendering; each text fit names the faces it was measured with.".into(),
                ],
                records: Box::new(
                    selected
                        .into_iter()
                        .skip(offset)
                        .map(move |(index, slide)| render_record(document, index, slide, *png_width)),
                ),
            }
        }
    })
}

fn deck_record(document: &SlidesDocument) -> Value {
    let descriptor = document.descriptor();
    json!({
        "width": descriptor.width,
        "height": descriptor.height,
        "slide_count": descriptor.slides.len(),
        "format": document.format(),
        "has_macros": descriptor.has_macros,
        "macros": descriptor.macros,
        "part_count": descriptor.part_count,
        "layout_count": descriptor.layouts.len(),
        "capabilities": descriptor.capabilities,
        "limits": descriptor.limits,
        "warnings": descriptor.warnings,
    })
}

/// The receipt without its slide snapshots (`before`, `after`): they grow
/// with every object on a touched slide, and would push an edit to a dense
/// slide over the result budget. `changed_slides` names the slides `after`
/// holds, whose post-state a `shapes` inspection reads.
fn receipt_summary(receipt: &SlidesEditReceipt) -> Value {
    let mut summary = json!(receipt);
    if let Some(object) = summary.as_object_mut() {
        object.remove("before");
        object.remove("after");
        object.insert(
            "changed_slides".into(),
            json!(receipt
                .after
                .iter()
                .map(|slide| &slide.part)
                .collect::<Vec<_>>()),
        );
    }
    summary
}

/// A slide object as the descriptor holds it, less what grows with its
/// content: its text's formatting (about a kilobyte a run) becomes plain
/// `text`; a table becomes its size, its cells paged by the `table` kind; a
/// group's or chart's members, which no anchor reaches, are counted. A
/// table's or chart's `retained_text` repeats its cells or data, so it is
/// left out.
fn shape_record(shape: &SlideShape) -> Value {
    let mut record = json!(shape);
    if let Some(object) = record.as_object_mut() {
        for field in ["members", "paragraphs", "table"] {
            object.remove(field);
        }
        object.insert("member_count".into(), json!(shape.members.len()));
        object.insert("text".into(), json!(shape.text()));
        object.insert("paragraph_count".into(), json!(shape.paragraphs.len()));
        object.insert(
            "table".into(),
            json!(shape.table.as_ref().map(|table| json!({
                "row_count": table.rows.len(),
                "column_count": table.columns.len(),
                "has_merged_cells": table
                    .rows
                    .iter()
                    .flat_map(|row| &row.cells)
                    .any(|cell| cell.merged),
            }))),
        );
        if shape.table.is_some() || shape.chart.is_some() {
            object.remove("retained_text");
        }
    }
    record
}

/// Fields that place a record, each bounded in size, kept when the record is
/// left out.
const IDENTITY_FIELDS: [&str; 7] = [
    "slide_index",
    "part",
    "anchor",
    "kind",
    "row",
    "column",
    "cell",
];

/// A record over the page budget, replaced by its identity fields, its size
/// and how to read it, so paging moves past it instead of stopping there.
fn omitted_record(record: &Value, bytes: usize, budget: usize, query: &PptxQuery) -> Value {
    let mut stub: serde_json::Map<String, Value> = IDENTITY_FIELDS
        .iter()
        .filter_map(|field| Some((field.to_string(), record.get(*field)?.clone())))
        .collect();
    let remedy = match query {
        PptxQuery::Render {
            png_width: Some(_), ..
        } => "ask for this slide with a smaller png_width, or without one",
        _ => "find reads its text in excerpts",
    };
    stub.insert("omitted".into(), json!(true));
    stub.insert("bytes".into(), json!(bytes));
    stub.insert(
        "reason".into(),
        json!(format!(
            "Left out: {bytes} bytes is over the {budget}-byte page budget; {remedy}"
        )),
    );
    Value::Object(stub)
}

fn render_record(
    document: &SlidesDocument,
    index: usize,
    slide: &Slide,
    png_width: Option<u32>,
) -> Result<Value, EditSessionError> {
    let render = document.render_with(index, SlideFaceEmbedding::Referenced)?;
    let mut record = json!({
        "slide_index": index,
        "part": slide.part,
        "text_fit": render.text_fit,
        "faces": render.faces,
        "warnings": render.warnings,
    });
    if let Some(width) = png_width {
        let png = document.render_png(index, width)?;
        record["png"] = json!({
            "width": width,
            "media_type": "image/png",
            "base64": BASE64.encode(png),
        });
    }
    Ok(record)
}

fn find_slide<'a>(slides: &'a [Slide], part: &str) -> Result<(usize, &'a Slide), EditSessionError> {
    slides
        .iter()
        .enumerate()
        .find(|(_, slide)| slide.part == part)
        .ok_or_else(|| {
            error(
                EditSessionErrorCode::InvalidRequest,
                "slide_part names no slide in this revision; inspect slides for the parts",
            )
        })
}

/// Every slide, or the one `part` names.
fn select_slides<'a>(
    slides: &'a [Slide],
    part: Option<&str>,
) -> Result<Vec<(usize, &'a Slide)>, EditSessionError> {
    match part {
        Some(part) => Ok(vec![find_slide(slides, part)?]),
        None => Ok(slides.iter().enumerate().collect()),
    }
}

/// The result-byte gate, free so the apply admission can run it while the
/// deck is borrowed mutably.
fn check_result_size(max_result_bytes: usize, value: &Value) -> Result<(), EditSessionError> {
    if serialized_size(value)? > max_result_bytes.saturating_sub(AUDIT_RESERVE_BYTES) {
        return Err(error(
            EditSessionErrorCode::ResourceLimit,
            "The result exceeds this host's byte budget; use a smaller transaction or a narrower query",
        ));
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
        .map_err(|failure| error(EditSessionErrorCode::InvalidRequest, failure.to_string()))?;
    Ok(counter.0)
}

fn inspection_cursor(
    request: &InspectPptxRequest,
    offset: usize,
) -> Result<String, EditSessionError> {
    let context =
        serde_json::to_vec(&(&request.pptx_id, &request.revision, &request.query, offset))
            .map_err(|failure| error(EditSessionErrorCode::InvalidRequest, failure.to_string()))?;
    Ok(format!("v1:{offset}:{:x}", Sha256::digest(context)))
}

fn check_revision_hash(revision: &SlidesRevision) -> Result<(), EditSessionError> {
    if revision.content_hash.len() != 64
        || !revision
            .content_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(error(
            EditSessionErrorCode::InvalidRequest,
            "Invalid revision.content_hash: expected exactly 64 hexadecimal characters. Copy the complete revision object from the latest open, inspect or apply result.",
        ));
    }
    Ok(())
}

fn validate_reference(reference: &str) -> Result<(), EditSessionError> {
    if serialized_size(&reference)? > MAX_REFERENCE_BYTES {
        return Err(error(
            EditSessionErrorCode::ResourceLimit,
            format!("References must fit {MAX_REFERENCE_BYTES} JSON-encoded bytes"),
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

fn unknown_pptx_id() -> EditSessionError {
    error(
        EditSessionErrorCode::InvalidRequest,
        "Unknown or closed pptx_id; open the deck again",
    )
}

fn unknown_tool() -> EditSessionError {
    error(
        EditSessionErrorCode::InvalidRequest,
        "Unknown GlassSlides tool",
    )
}

fn error(code: EditSessionErrorCode, message: impl Into<String>) -> EditSessionError {
    EditSessionError::new(code, message)
}

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, EditSessionError> {
    serde_json::from_value(value)
        .map_err(|failure| error(EditSessionErrorCode::InvalidRequest, failure.to_string()))
}

/// Tool names, descriptions and input schemas. The schemas are generated
/// from the request types, which embed the core operation union, so a new
/// core operation cannot be missing; every bound a description states is
/// read from the constant that enforces it.
pub fn tool_catalog() -> Value {
    let limits = RESOURCE_LIMITS;
    json!([
        {
            "name": "open_pptx",
            "description": format!(
                "Open host-resolved PPTX, PPTM or POTX bytes, or create a deck of 1 to {} slides from the bundled template, each with a title, body bullets and notes. Returns a revision-bound handle and the deck summary: copy pptx_id and revision into later calls. References are at most {MAX_REFERENCE_BYTES} JSON-encoded bytes. Native PowerPoint rendering is unverified.",
                limits.max_created_slides
            ),
            "inputSchema": schema_for!(OpenPptxRequest),
        },
        {
            "name": "inspect_pptx",
            "description": format!(
                "Read one page of records at an exact revision, at most {MAX_INSPECT_LIMIT} a page and fewer when the result byte budget ends it; follow next_cursor until complete. Kinds: deck; slides; shapes (one slide's objects with anchors, plain text, geometry, a table's size and a chart's data; no text formatting); table (one table's cells by the row and column set_table_cell_text takes); find (case-insensitive, at most {} hits); layouts; notes; unmappable (objects kept byte-identical but neither previewed nor edited); render (GlassSlides' own preview: each text object's measured fit and the faces measured with, and a PNG from {} to {} pixels wide when png_width is given). The preview is not PowerPoint's. A record too large for one page comes back as a stub with its place, omitted true and the reason.",
                limits.max_search_hits, limits.min_render_width, limits.max_render_width
            ),
            "inputSchema": schema_for!(InspectPptxRequest),
        },
        {
            "name": "apply_pptx_edits",
            "description": format!(
                "Apply 1 to {} edits atomically at base_revision; reopen/verify output; refuse no-ops. insert_image_from_asset: PNG/JPEG, at most {} bytes, {} pixels a side, {} pixels in all; {MAX_TRANSACTION_ASSET_BYTES} bytes of pictures a transaction. Each slide previews at most {} bytes of pictures; other media loads per slide. Publishes nothing. recovery_available=true requires host-retained exact edited bytes and a discoverable private receipt, not a finished output. Read receipt, then save (verifies before publication).",
                limits.max_transaction_operations,
                limits.max_image_preview_bytes,
                limits.max_image_preview_edge_pixels,
                limits.max_image_preview_pixels,
                limits.image_preview_budget_bytes
            ),
            "inputSchema": schema_for!(ApplyPptxEditsRequest),
        },
        {
            "name": "verify_pptx_edits",
            "description": "Replay the last transaction on its pinned pre-edit snapshot and require the same bytes, reusing successful verification only for the identical base, transaction and output. Optional before save, which performs this check. Reports rendered_verified false: nothing opens the deck in PowerPoint; inspect_pptx's render kind shows GlassSlides' own preview.",
            "inputSchema": schema_for!(VerifyPptxEditsRequest),
        },
        {
            "name": "save_pptx",
            "description": "Publish the replayed bytes through the host's source guard, destination policy and audit, under the format the package declares (pptx, pptm or potx).",
            "inputSchema": schema_for!(SavePptxRequest),
        },
    ])
}

#[cfg(test)]
mod replay_cache_tests {
    use super::*;

    #[test]
    fn successful_replay_is_reused_only_for_the_same_transaction_and_revision() {
        let document = SlidesDocument::create(&[SlidesCreateSlide {
            title: "Original".into(),
            bullets: vec![],
            notes: vec![],
        }])
        .unwrap();
        let anchor = document.descriptor().slides[0]
            .shapes
            .iter()
            .find(|shape| shape.editable_text)
            .unwrap()
            .anchor
            .clone();
        let mut deck = OpenDeck {
            session: SlidesSession::new(document, SlidesSessionLimits::default()).unwrap(),
            source: None,
            source_revision: None,
            verified_replay: Cell::new(None),
        };
        for text in ["First edit", "Second edit"] {
            let transaction = SlidesTransaction {
                base_revision: deck.document().unwrap().revision().clone(),
                actor: None,
                edits: vec![SlidesOperation::SetText {
                    anchor: anchor.clone(),
                    text: text.into(),
                }],
            };
            let previous_key = deck.verified_replay.get();
            deck.session.apply(&transaction).unwrap();
            let verified = deck.verify().unwrap().unwrap();
            assert_ne!(deck.verified_replay.get(), previous_key);
            assert_eq!(
                &verified.output_revision,
                deck.document().unwrap().revision()
            );
            let key = deck.verified_replay.get();
            let repeated = deck.verify().unwrap().unwrap();
            assert_eq!(deck.verified_replay.get(), key);
            assert_eq!(
                serde_json::to_value(verified).unwrap(),
                serde_json::to_value(repeated).unwrap()
            );
        }
    }
}
