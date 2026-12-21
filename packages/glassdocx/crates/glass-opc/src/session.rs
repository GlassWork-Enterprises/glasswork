//! Bounded, re-entrant edit sessions for embedding hosts.
//!
//! [`EditSession`] is the format-neutral session mechanics behind the
//! document tools: revision-guarded apply, bounded snapshot history with
//! multi-level undo/redo, a revision-stamped event journal, and retention
//! of the transaction and receipt behind each history entry so a host can
//! independently replay what it retained (verify/save) without keeping a
//! second copy of that state. Hosts retain their own source/output policy;
//! this module never opens a path.
//!
//! Surfaces plug in by implementing [`SessionDocument`] (DOCX does in
//! `glassdocx-core`; slides do in `glassslides-core`) plus
//! [`SessionTransaction`] and [`SessionReceipt`]. Replay stays a surface
//! concern; the session only retains what replay needs.
//!
//! This is the shared abstraction the substrates extract toward: one
//! implementation, instantiated per format, instead of a fork per surface.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditSessionErrorCode {
    InvalidDocument,
    InvalidRequest,
    StaleRevision,
    EditRefused,
    VerificationFailed,
    HistoryUnavailable,
    Disposed,
    ResourceLimit,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EditSessionError {
    pub code: EditSessionErrorCode,
    pub message: String,
}
impl std::fmt::Display for EditSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for EditSessionError {}
impl EditSessionError {
    pub fn new(code: EditSessionErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// What a snapshot-based [`EditSession`] needs from its document type.
/// Implemented once per surface; the session mechanics — bounded history,
/// the event journal, revision guards — are shared.
pub trait SessionDocument: Sized {
    /// Content-addressed identity; equality is the staleness check.
    type Revision: Clone + PartialEq;
    type Transaction: SessionTransaction<Revision = Self::Revision>;
    type Receipt: SessionReceipt<Revision = Self::Revision> + Clone;
    fn revision(&self) -> &Self::Revision;
    /// Retained byte size of one snapshot; the history bound accounts it.
    fn byte_len(&self) -> usize;
    fn apply(
        &self,
        transaction: &Self::Transaction,
    ) -> Result<(Self, Self::Receipt), EditSessionError>;
}

/// What the session needs from a transaction: the revision it was composed
/// against. The session refuses transactions that do not name one.
/// `Clone` keeps the existing `apply(&transaction)` call shape: the session
/// clones only when it commits.
pub trait SessionTransaction: Clone {
    type Revision: Clone + PartialEq;
    fn base_revision(&self) -> Option<&Self::Revision>;
    /// Serialized footprint of the retained transaction. The session adds
    /// this to its retained-byte total, so a deep history of large
    /// transactions cannot slip past the byte budget uncounted.
    fn metadata_bytes(&self) -> usize;
}

/// What the session reads off an apply receipt. Receipts stay
/// surface-owned; the session only needs these facts to refuse
/// unverifiable output, to stamp its event journal, and to account the
/// retained receipt against the byte budget.
pub trait SessionReceipt {
    type Revision: Clone + PartialEq;
    fn base_revision(&self) -> &Self::Revision;
    fn output_revision(&self) -> &Self::Revision;
    fn verification_passed(&self) -> bool;
    /// Format-specific checks that failed. The session keeps these actionable
    /// details when refusing a commit; it never publishes an unverified edit.
    fn verification_failure_details(&self) -> Option<String> {
        None
    }
    /// Serialized footprint of the retained receipt; see
    /// [`SessionTransaction::metadata_bytes`].
    fn metadata_bytes(&self) -> usize;
}

/// Serialized footprint for retention accounting, counted without
/// allocating. A value that cannot serialize counts as zero: every surface
/// here is plain Serialize data, and the agent's admission gate already
/// refuses unserializable receipts before they are retained.
/// The serialized footprint of a retained value, for session byte
/// accounting. Surfaces use this to implement [`SessionDocument::byte_len`]
/// and the `metadata_bytes` trait methods without each re-deriving the
/// measuring convention.
pub fn serialized_len(value: &impl Serialize) -> usize {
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
        .map(|()| counter.0)
        .unwrap_or(0)
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditSessionLimits {
    pub max_history_revisions: usize,
    pub max_history_bytes: usize,
    pub max_events: usize,
}
impl Default for EditSessionLimits {
    fn default() -> Self {
        Self {
            max_history_revisions: 32,
            max_history_bytes: 128 * 1024 * 1024,
            max_events: 256,
        }
    }
}
impl EditSessionLimits {
    /// Per-surface budgets: a slides deck and a 100k-paragraph DOCX do not
    /// share a sensible history bound. The defaults stay conservative.
    pub fn new(max_history_revisions: usize, max_history_bytes: usize, max_events: usize) -> Self {
        Self {
            max_history_revisions,
            max_history_bytes,
            max_events,
        }
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditSessionEventKind {
    Opened,
    Applied,
    Undone,
    Redone,
    Disposed,
}
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EditSessionEvent<R> {
    pub sequence: u64,
    pub kind: EditSessionEventKind,
    pub revision: R,
    pub previous_revision: Option<R>,
}
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditSessionEventPage<R> {
    pub events: Vec<EditSessionEvent<R>>,
    pub next_cursor: u64,
    /// Events since the supplied cursor have expired from the bounded log.
    pub history_gap: bool,
    pub has_more: bool,
}

/// One history frame: a retained snapshot plus the transaction and receipt
/// that produced it, so a host can independently replay the last edit
/// without keeping its own copy of either. A frame never changes once
/// retained, and measuring one means serializing its transaction and
/// receipt, so both sizes are measured at push and carried here: accounting
/// walks the whole history without re-serializing anything.
#[derive(Debug, Clone)]
struct HistoryEntry<D: SessionDocument> {
    document: D,
    /// The transaction that produced `document`; `None` for the opened base.
    transaction: Option<D::Transaction>,
    /// The receipt for that transaction; `None` for the opened base.
    receipt: Option<D::Receipt>,
    /// `document.byte_len()`, measured when this frame was pushed.
    document_bytes: usize,
    /// Serialized footprint of `transaction` + `receipt`, likewise.
    metadata_bytes: usize,
}
impl<D: SessionDocument> HistoryEntry<D> {
    /// Everything this frame retains: the snapshot plus its metadata.
    fn retained_bytes(&self) -> usize {
        self.document_bytes.saturating_add(self.metadata_bytes)
    }
}

/// The serialized footprint of a retained transaction/receipt pair.
fn metadata_bytes<D: SessionDocument>(
    transaction: Option<&D::Transaction>,
    receipt: Option<&D::Receipt>,
) -> usize {
    transaction
        .map(|transaction| transaction.metadata_bytes())
        .unwrap_or(0)
        .saturating_add(receipt.map(|receipt| receipt.metadata_bytes()).unwrap_or(0))
}

/// One independently owned editing session. Histories hold exact document
/// bytes, so undo/redo restores the full retained source instead of
/// reconstructing it.
pub struct EditSession<D: SessionDocument> {
    document: Option<D>,
    /// `document.byte_len()` for the live revision, measured when it was
    /// installed. See [`HistoryEntry`]: measuring is not free, and a
    /// snapshot does not change once retained.
    live_bytes: usize,
    last_transaction: Option<D::Transaction>,
    last_receipt: Option<D::Receipt>,
    /// Serialized footprint of `last_transaction` + `last_receipt`.
    last_metadata_bytes: usize,
    undo: VecDeque<HistoryEntry<D>>,
    redo: Vec<HistoryEntry<D>>,
    events: VecDeque<EditSessionEvent<D::Revision>>,
    sequence: u64,
    limits: EditSessionLimits,
}
impl<D: SessionDocument> EditSession<D> {
    pub fn new(document: D, limits: EditSessionLimits) -> Result<Self, EditSessionError> {
        if limits.max_events == 0 {
            return Err(EditSessionError::new(
                EditSessionErrorCode::InvalidRequest,
                "max_events must be positive",
            ));
        }
        let revision = document.revision().clone();
        let live_bytes = document.byte_len();
        let mut session = Self {
            document: Some(document),
            live_bytes,
            last_transaction: None,
            last_receipt: None,
            last_metadata_bytes: 0,
            undo: VecDeque::new(),
            redo: Vec::new(),
            events: VecDeque::new(),
            sequence: 0,
            limits,
        };
        session.emit(EditSessionEventKind::Opened, revision, None);
        Ok(session)
    }
    pub fn document(&self) -> Result<&D, EditSessionError> {
        self.document.as_ref().ok_or_else(|| {
            EditSessionError::new(
                EditSessionErrorCode::Disposed,
                "The document session has been disposed",
            )
        })
    }
    /// The snapshot the last transaction was applied to: the base a host
    /// replays against. `None` before the first apply.
    pub fn previous_document(&self) -> Option<&D> {
        self.undo.back().map(|entry| &entry.document)
    }
    /// The transaction behind the current document; `None` before the
    /// first apply. Retained so verify/save can replay without a copy.
    pub fn last_transaction(&self) -> Option<&D::Transaction> {
        self.last_transaction.as_ref()
    }
    /// The receipt behind the current document; `None` before the first apply.
    pub fn last_receipt(&self) -> Option<&D::Receipt> {
        self.last_receipt.as_ref()
    }
    /// Retained bytes: the live document, every history frame, and the
    /// serialized transaction/receipt metadata behind the current
    /// revision. This is exact for everything the session retains — a host
    /// byte budget built on it never under-counts — except that history
    /// trimming (below) can only shrink the total after the fact.
    pub fn retained_bytes(&self) -> usize {
        let history: usize = self
            .undo
            .iter()
            .chain(&self.redo)
            .map(HistoryEntry::retained_bytes)
            .sum();
        self.live_bytes
            .saturating_add(history)
            .saturating_add(self.last_metadata_bytes)
    }
    pub fn limits(&self) -> &EditSessionLimits {
        &self.limits
    }
    fn check_revision(&self, expected: &D::Revision) -> Result<(), EditSessionError> {
        if self.document()?.revision() != expected {
            return Err(EditSessionError::new(
                EditSessionErrorCode::StaleRevision,
                "The document changed; inspect its current revision before editing",
            ));
        }
        Ok(())
    }
    /// Apply one transaction: revision-guarded, verified against the
    /// reopened document, and committed as one snapshot pair or not at all.
    /// Emits `Applied` exactly when the revision moves. No-op transactions
    /// fail closed via `D::apply` before anything commits.
    pub fn apply(&mut self, transaction: &D::Transaction) -> Result<D::Receipt, EditSessionError> {
        self.apply_if(transaction, |_, _| Ok(()))
    }

    /// Apply with host admission control. The transaction is revision-checked
    /// and applied to a candidate output first; `admission` sees the
    /// candidate output and receipt and can refuse (returning `Err`) before
    /// anything is committed or any event is emitted. A refusal leaves the
    /// session exactly as it was: document, history, redo, events, and
    /// retained metadata untouched. Hosts use this to enforce their own
    /// byte/result budgets atomically with the commit.
    pub fn apply_if(
        &mut self,
        transaction: &D::Transaction,
        admission: impl FnOnce(&D, &D::Receipt) -> Result<(), EditSessionError>,
    ) -> Result<D::Receipt, EditSessionError> {
        let expected = transaction
            .base_revision()
            .ok_or_else(|| {
                EditSessionError::new(
                    EditSessionErrorCode::InvalidRequest,
                    "Session transactions require base_revision",
                )
            })?
            .clone();
        self.check_revision(&expected)?;
        let (output, receipt) = self.document()?.apply(transaction)?;
        if !receipt.verification_passed() {
            return Err(EditSessionError::new(
                EditSessionErrorCode::VerificationFailed,
                receipt.verification_failure_details().unwrap_or_else(|| {
                    "The edit failed reopened-document verification".to_string()
                }),
            ));
        }
        admission(&output, &receipt)?;
        if output.revision() != &expected {
            // Measure the new live revision and its metadata once, here; the
            // retiring measurements travel with the frame they describe.
            let output_bytes = output.byte_len();
            let committed_metadata = metadata_bytes::<D>(Some(transaction), Some(&receipt));
            let previous = self.document.replace(output).expect("checked live session");
            let previous_bytes = std::mem::replace(&mut self.live_bytes, output_bytes);
            let previous_metadata =
                std::mem::replace(&mut self.last_metadata_bytes, committed_metadata);
            let previous_transaction = self.last_transaction.replace(transaction.clone());
            let previous_receipt = self.last_receipt.replace(receipt.clone());
            self.undo.push_back(HistoryEntry {
                document: previous,
                transaction: previous_transaction,
                receipt: previous_receipt,
                document_bytes: previous_bytes,
                metadata_bytes: previous_metadata,
            });
            self.redo.clear();
            self.trim_history();
            self.emit(
                EditSessionEventKind::Applied,
                receipt.output_revision().clone(),
                Some(expected),
            );
        }
        Ok(receipt)
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo(&mut self, expected: &D::Revision) -> Result<D::Revision, EditSessionError> {
        self.check_revision(expected)?;
        let frame = self.undo.pop_back().ok_or_else(|| {
            EditSessionError::new(
                EditSessionErrorCode::HistoryUnavailable,
                "No retained revision is available to undo",
            )
        })?;
        let HistoryEntry {
            document,
            transaction,
            receipt,
            document_bytes,
            metadata_bytes,
        } = frame;
        let revision = document.revision().clone();
        let current = self
            .document
            .replace(document)
            .expect("checked live session");
        let current_bytes = std::mem::replace(&mut self.live_bytes, document_bytes);
        let current_metadata = std::mem::replace(&mut self.last_metadata_bytes, metadata_bytes);
        let current_transaction = std::mem::replace(&mut self.last_transaction, transaction);
        let current_receipt = std::mem::replace(&mut self.last_receipt, receipt);
        self.redo.push(HistoryEntry {
            document: current,
            transaction: current_transaction,
            receipt: current_receipt,
            document_bytes: current_bytes,
            metadata_bytes: current_metadata,
        });
        self.trim_history();
        self.emit(
            EditSessionEventKind::Undone,
            revision.clone(),
            Some(expected.clone()),
        );
        Ok(revision)
    }
    pub fn redo(&mut self, expected: &D::Revision) -> Result<D::Revision, EditSessionError> {
        self.check_revision(expected)?;
        let frame = self.redo.pop().ok_or_else(|| {
            EditSessionError::new(
                EditSessionErrorCode::HistoryUnavailable,
                "No retained revision is available to redo",
            )
        })?;
        let HistoryEntry {
            document,
            transaction,
            receipt,
            document_bytes,
            metadata_bytes,
        } = frame;
        let revision = document.revision().clone();
        let current = self
            .document
            .replace(document)
            .expect("checked live session");
        let current_bytes = std::mem::replace(&mut self.live_bytes, document_bytes);
        let current_metadata = std::mem::replace(&mut self.last_metadata_bytes, metadata_bytes);
        let current_transaction = std::mem::replace(&mut self.last_transaction, transaction);
        let current_receipt = std::mem::replace(&mut self.last_receipt, receipt);
        self.undo.push_back(HistoryEntry {
            document: current,
            transaction: current_transaction,
            receipt: current_receipt,
            document_bytes: current_bytes,
            metadata_bytes: current_metadata,
        });
        self.trim_history();
        self.emit(
            EditSessionEventKind::Redone,
            revision.clone(),
            Some(expected.clone()),
        );
        Ok(revision)
    }
    /// Forget the redo stack, e.g. after rolling back a refused apply.
    pub fn clear_redo(&mut self) {
        self.redo.clear();
    }
    /// Poll a revision-stamped event subscription. A stale cursor explicitly
    /// reports a gap instead of presenting an incomplete history as complete.
    pub fn events_after(&self, cursor: u64, limit: usize) -> EditSessionEventPage<D::Revision> {
        let events: Vec<_> = self
            .events
            .iter()
            .filter(|event| event.sequence > cursor)
            .take(limit.clamp(1, 500))
            .cloned()
            .collect();
        let next_cursor = events.last().map_or(cursor, |event| event.sequence);
        EditSessionEventPage {
            history_gap: self
                .events
                .front()
                .is_some_and(|event| cursor.saturating_add(1) < event.sequence),
            has_more: self
                .events
                .back()
                .is_some_and(|event| event.sequence > next_cursor),
            events,
            next_cursor,
        }
    }
    pub fn dispose(&mut self) {
        if let Some(document) = self.document.take() {
            self.undo.clear();
            self.redo.clear();
            self.last_transaction = None;
            self.last_receipt = None;
            self.live_bytes = 0;
            self.last_metadata_bytes = 0;
            self.emit(
                EditSessionEventKind::Disposed,
                document.revision().clone(),
                None,
            );
        }
    }
    fn emit(
        &mut self,
        kind: EditSessionEventKind,
        revision: D::Revision,
        previous_revision: Option<D::Revision>,
    ) {
        self.sequence = self.sequence.saturating_add(1);
        self.events.push_back(EditSessionEvent {
            sequence: self.sequence,
            kind,
            revision,
            previous_revision,
        });
        while self.events.len() > self.limits.max_events {
            self.events.pop_front();
        }
    }
    fn trim_history(&mut self) {
        // The history bound counts everything the frames retain — snapshots
        // and their metadata alike — so it stays the same measure as
        // `retained_bytes`, just scoped to history.
        let mut bytes: usize = self
            .undo
            .iter()
            .chain(&self.redo)
            .map(HistoryEntry::retained_bytes)
            .sum();
        while self.undo.len() + self.redo.len() > self.limits.max_history_revisions
            || bytes > self.limits.max_history_bytes
        {
            let removed = self.undo.pop_front().or_else(|| {
                if self.redo.is_empty() {
                    None
                } else {
                    Some(self.redo.remove(0))
                }
            });
            let Some(entry) = removed else {
                break;
            };
            bytes = bytes.saturating_sub(entry.retained_bytes());
        }
    }
}
