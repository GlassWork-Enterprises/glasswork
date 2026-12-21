//! The DOCX instantiation of the shared [`glass_opc::session`] mechanics.
//!
//! [`DocxSession`] is [`EditSession`]`<DocxDocument>`: revision-guarded
//! apply, bounded snapshot history, and the revision-stamped event journal,
//! with DOCX's transaction/receipt types plugged into the shared traits.
//! [`verify_transaction`] stays DOCX-specific on purpose: replay is a
//! surface concern, the session only retains what replay needs.

use super::{DocxDocument, DocxEditReceipt, DocxRevision, DocxTransaction};

pub use glass_opc::session::{
    serialized_len, EditSession, EditSessionError, EditSessionErrorCode, EditSessionEvent,
    EditSessionEventKind, EditSessionEventPage, EditSessionLimits, SessionDocument, SessionReceipt,
    SessionTransaction,
};

impl SessionTransaction for DocxTransaction {
    type Revision = DocxRevision;
    fn base_revision(&self) -> Option<&DocxRevision> {
        self.base_revision.as_ref()
    }
    fn metadata_bytes(&self) -> usize {
        serialized_len(self)
    }
}

impl SessionReceipt for DocxEditReceipt {
    type Revision = DocxRevision;
    fn base_revision(&self) -> &DocxRevision {
        &self.base_revision
    }
    fn output_revision(&self) -> &DocxRevision {
        &self.output_revision
    }
    fn verification_passed(&self) -> bool {
        self.verification.passed
    }
    fn verification_failure_details(&self) -> Option<String> {
        (!self.verification.checks_failed.is_empty())
            .then(|| self.verification.checks_failed.join("; "))
    }
    fn metadata_bytes(&self) -> usize {
        serialized_len(self)
    }
}

/// The original DOCX session name, now one instantiation of the shared
/// mechanics. Existing callers (`apply(&transaction)`, `undo`, `redo`,
/// `events_after`, `dispose`) keep compiling unchanged.
pub type DocxSession = EditSession<DocxDocument>;
/// DOCX instantiation of the shared session limits.
pub type DocxSessionLimits = EditSessionLimits;
/// DOCX instantiation of the shared event journal types.
pub type DocxEvent = EditSessionEvent<DocxRevision>;
pub type DocxEventKind = EditSessionEventKind;
pub type DocxEventPage = EditSessionEventPage<DocxRevision>;
/// The session error keeps its original name as an alias while the
/// format-neutral `EditSessionError` becomes canonical.
pub type GlassDocxError = EditSessionError;
pub type GlassDocxErrorCode = EditSessionErrorCode;

impl SessionDocument for DocxDocument {
    type Revision = DocxRevision;
    type Transaction = DocxTransaction;
    type Receipt = DocxEditReceipt;
    fn revision(&self) -> &DocxRevision {
        self.revision()
    }
    /// A retained `DocxDocument` owns its source bytes *and* its parsed
    /// descriptor; both survive in every history snapshot, so both count.
    /// Measuring the descriptor means serializing it, which is why the
    /// session caches this per revision rather than per accounting call.
    fn byte_len(&self) -> usize {
        self.source_bytes()
            .len()
            .saturating_add(serialized_len(self.descriptor()))
    }
    fn apply(
        &self,
        transaction: &DocxTransaction,
    ) -> Result<(Self, DocxEditReceipt), EditSessionError> {
        DocxDocument::apply(self, transaction)
            .map_err(|message| EditSessionError::new(EditSessionErrorCode::EditRefused, message))
    }
}

/// Independently replay the supplied transaction against its base and compare
/// the actual output bytes. Client-supplied receipt booleans are never trusted.
pub fn verify_transaction(
    base: Vec<u8>,
    transaction: &DocxTransaction,
    output: &[u8],
) -> Result<DocxEditReceipt, EditSessionError> {
    let document = DocxDocument::open(base)
        .map_err(|message| EditSessionError::new(EditSessionErrorCode::InvalidDocument, message))?;
    if transaction.base_revision.as_ref() != Some(document.revision()) {
        return Err(EditSessionError::new(
            EditSessionErrorCode::StaleRevision,
            "Verification requires the transaction's exact base revision",
        ));
    }
    let (replayed, receipt) = document
        .apply(transaction)
        .map_err(|message| EditSessionError::new(EditSessionErrorCode::EditRefused, message))?;
    if replayed.source_bytes() != output || !receipt.verification.passed {
        return Err(EditSessionError::new(
            EditSessionErrorCode::VerificationFailed,
            "The supplied output does not match the verified deterministic replay",
        ));
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::super::{DocxCreateSpec, DocxNewParagraph, DocxOperation};
    use super::*;
    fn document() -> DocxDocument {
        DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![DocxNewParagraph {
                text: "Original".into(),
                style: None,
            }],
            ..Default::default()
        })
        .unwrap()
    }
    fn transaction(session: &EditSession<DocxDocument>, text: &str) -> DocxTransaction {
        let document = session.document().unwrap();
        DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: None,
            date: None,
            edits: vec![DocxOperation::SetParagraphText {
                anchor: document.descriptor().paragraphs[0].anchor.clone(),
                text: text.into(),
            }],
        }
    }
    #[test]
    fn independent_sessions_restore_exact_bytes_and_invalidate_redo_on_branch() {
        let mut first = EditSession::new(document(), Default::default()).unwrap();
        let second = EditSession::new(document(), Default::default()).unwrap();
        let original = first.document().unwrap().source_bytes().to_vec();
        let receipt = first.apply(&transaction(&first, "Changed")).unwrap();
        let output = first.document().unwrap().source_bytes().to_vec();
        assert_eq!(
            receipt.output_revision,
            *first.document().unwrap().revision()
        );
        first.undo(&receipt.output_revision).unwrap();
        assert_eq!(first.document().unwrap().source_bytes(), original);
        first.redo(&receipt.base_revision).unwrap();
        assert_eq!(first.document().unwrap().source_bytes(), output);
        first.undo(&receipt.output_revision).unwrap();
        first.apply(&transaction(&first, "New branch")).unwrap();
        assert!(!first.can_redo());
        assert_eq!(second.document().unwrap().source_bytes(), original);
    }
    #[test]
    fn replay_verification_rejects_a_different_valid_document_and_stale_history() {
        let mut session = EditSession::new(document(), Default::default()).unwrap();
        let base = session.document().unwrap().source_bytes().to_vec();
        let transaction = transaction(&session, "Changed");
        let receipt = session.apply(&transaction).unwrap();
        // The session retains the transaction and its base so a host can
        // replay without keeping a second copy of either.
        let retained_base = session
            .previous_document()
            .expect("base retained")
            .source_bytes()
            .to_vec();
        assert_eq!(retained_base, base);
        assert!(verify_transaction(
            retained_base,
            session.last_transaction().expect("transaction retained"),
            session.document().unwrap().source_bytes()
        )
        .is_ok());
        assert_eq!(
            verify_transaction(base.clone(), &transaction, &base)
                .unwrap_err()
                .code,
            EditSessionErrorCode::VerificationFailed
        );
        assert_eq!(
            session.undo(&receipt.base_revision).unwrap_err().code,
            EditSessionErrorCode::StaleRevision
        );
    }
    #[test]
    fn bounded_history_events_and_disposal_are_observable() {
        let mut session = EditSession::new(
            document(),
            EditSessionLimits {
                max_history_revisions: 1,
                max_history_bytes: usize::MAX,
                max_events: 2,
            },
        )
        .unwrap();
        session.apply(&transaction(&session, "One")).unwrap();
        let receipt = session.apply(&transaction(&session, "Two")).unwrap();
        let page = session.events_after(0, 1);
        assert!(page.history_gap && page.has_more);
        assert_eq!(page.events[0].kind, EditSessionEventKind::Applied);
        session.undo(&receipt.output_revision).unwrap();
        assert!(!session.can_undo());
        session.dispose();
        assert_eq!(
            session.document().unwrap_err().code,
            EditSessionErrorCode::Disposed
        );
        assert!(!session.can_redo());
        assert_eq!(
            session.events_after(0, 10).events.last().unwrap().kind,
            EditSessionEventKind::Disposed
        );
    }
    #[test]
    fn a_transaction_without_a_base_revision_is_refused_before_anything_commits() {
        // The staleness guard is not advisory: a transaction that names no
        // base revision is refused before apply, commit, event, or
        // retention — never recorded as an unguarded edit.
        let mut session = EditSession::new(document(), Default::default()).unwrap();
        let retained_before = session.retained_bytes();
        let events_before = session.events_after(0, 100).events.len();
        let mut unguarded = transaction(&session, "Unguarded");
        unguarded.base_revision = None;
        let error = session.apply(&unguarded).unwrap_err();
        assert_eq!(error.code, EditSessionErrorCode::InvalidRequest);
        assert_eq!(session.retained_bytes(), retained_before);
        assert_eq!(session.events_after(0, 100).events.len(), events_before);
        assert!(session.last_transaction().is_none());
        assert!(session.last_receipt().is_none());
        assert!(!session.can_undo());
    }
    #[test]
    fn a_refused_admission_leaves_no_trace() {
        let mut session = EditSession::new(document(), Default::default()).unwrap();
        session.apply(&transaction(&session, "One")).unwrap();
        let before = session.document().unwrap().source_bytes().to_vec();
        let events_before = session.events_after(0, 100).events.len();
        let retained_before = session.retained_bytes();
        let refused = session.apply_if(&transaction(&session, "Two"), |_, _| {
            Err(EditSessionError::new(
                EditSessionErrorCode::ResourceLimit,
                "host budget refused",
            ))
        });
        assert_eq!(
            refused.unwrap_err().code,
            EditSessionErrorCode::ResourceLimit
        );
        // No commit, no Applied event, no retained growth, no redo residue.
        assert_eq!(session.document().unwrap().source_bytes(), before);
        assert_eq!(session.events_after(0, 100).events.len(), events_before);
        assert_eq!(session.retained_bytes(), retained_before);
        assert!(!session.can_redo());
        // The session still works afterwards.
        session.apply(&transaction(&session, "Two")).unwrap();
        assert_ne!(session.document().unwrap().source_bytes(), before);
    }

    #[test]
    fn rolling_back_a_refused_apply_restores_the_exact_session_state() {
        let mut session = EditSession::new(document(), Default::default()).unwrap();
        let original = session.document().unwrap().source_bytes().to_vec();
        session.apply(&transaction(&session, "One")).unwrap();
        let before = session.document().unwrap().source_bytes().to_vec();
        let revision_before = session.document().unwrap().revision().clone();
        session.apply(&transaction(&session, "Two")).unwrap();
        // A host that must refuse a valid apply (e.g. its own byte budget)
        // rolls back with undo plus clear_redo: no trace of the refused
        // edit may remain retained.
        let rolled_back = session.document().unwrap().revision().clone();
        session.undo(&rolled_back).unwrap();
        session.clear_redo();
        assert_eq!(session.document().unwrap().source_bytes(), before);
        assert_eq!(*session.document().unwrap().revision(), revision_before);
        let retained_base = session.previous_document().expect("base retained");
        assert_eq!(retained_base.source_bytes(), original);
        // Exact accounting: the two retained snapshots plus the
        // transaction/receipt behind the live revision. The rolled-back
        // second edit's metadata left with its redo frame. A snapshot is its
        // source bytes AND the descriptor the handle owns — spelled out here
        // rather than read back through `byte_len`, so dropping the
        // descriptor from the budget fails this test instead of agreeing
        // with itself.
        let snapshot = |document: &DocxDocument| {
            document.source_bytes().len().saturating_add(
                serde_json::to_vec(document.descriptor())
                    .expect("the descriptor serializes")
                    .len(),
            )
        };
        let metadata = session
            .last_transaction()
            .map(|transaction| transaction.metadata_bytes())
            .unwrap_or(0)
            .saturating_add(
                session
                    .last_receipt()
                    .map(|receipt| receipt.metadata_bytes())
                    .unwrap_or(0),
            );
        assert_eq!(
            session.retained_bytes(),
            snapshot(session.document().unwrap())
                .saturating_add(snapshot(retained_base))
                .saturating_add(metadata)
        );
        assert!(session.last_transaction().is_some());
        assert!(session.last_receipt().is_some());
    }
}
