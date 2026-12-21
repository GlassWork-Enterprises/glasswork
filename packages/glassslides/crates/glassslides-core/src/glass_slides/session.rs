//! Slides sessions: snapshot history, atomic byte-budget admission, and a
//! no-op verification gate, reusing the shared OPC session mechanics.
//!
//! [`verify_slides_transaction`] stays slides-specific on purpose: replay is a
//! surface concern, the session only retains what replay needs.

use super::{SlidesDocument, SlidesEditReceipt, SlidesRevision, SlidesTransaction};

pub use glass_opc::session::{
    serialized_len, EditSession, EditSessionError, EditSessionErrorCode, EditSessionEvent,
    EditSessionEventKind, EditSessionEventPage, EditSessionLimits, SessionDocument, SessionReceipt,
    SessionTransaction,
};

/// The host-facing slides session type: [`EditSession`] bound to [`SlidesDocument`].
pub type SlidesSession = EditSession<SlidesDocument>;
pub type SlidesSessionLimits = EditSessionLimits;
pub type SlidesEvent = EditSessionEvent<SlidesRevision>;
pub type SlidesEventKind = EditSessionEventKind;
pub type SlidesEventPage = EditSessionEventPage<SlidesRevision>;

impl SessionTransaction for SlidesTransaction {
    type Revision = SlidesRevision;

    fn base_revision(&self) -> Option<&SlidesRevision> {
        Some(&self.base_revision)
    }

    fn metadata_bytes(&self) -> usize {
        serialized_len(self)
    }
}

impl SessionReceipt for SlidesEditReceipt {
    type Revision = SlidesRevision;

    fn base_revision(&self) -> &SlidesRevision {
        &self.base_revision
    }

    fn output_revision(&self) -> &SlidesRevision {
        &self.output_revision
    }

    fn verification_passed(&self) -> bool {
        self.verification.passed
    }

    fn metadata_bytes(&self) -> usize {
        serialized_len(self)
    }
}

impl SessionDocument for SlidesDocument {
    type Revision = SlidesRevision;
    type Transaction = SlidesTransaction;
    type Receipt = SlidesEditReceipt;

    fn revision(&self) -> &SlidesRevision {
        self.revision()
    }

    fn byte_len(&self) -> usize {
        self.source_bytes()
            .len()
            .saturating_add(serialized_len(self.descriptor()))
            .saturating_add(self.preview_bytes())
    }

    fn apply(
        &self,
        transaction: &SlidesTransaction,
    ) -> Result<(Self, SlidesEditReceipt), EditSessionError> {
        SlidesDocument::apply(self, transaction).map_err(EditSessionError::from)
    }
}

/// Deterministic replay verifier: replays a recorded slides transaction
/// against a known base and rebuilds the committed receipt. Mirrors the DOCX
/// [`verify_transaction`](super::session) contract: the base must be the
/// transaction's exact base revision, and the replayed output bytes must
/// match the recorded bytes exactly.
pub fn verify_slides_transaction(
    base: Vec<u8>,
    transaction: &SlidesTransaction,
    output: &[u8],
) -> Result<SlidesEditReceipt, EditSessionError> {
    let document = SlidesDocument::open(base).map_err(EditSessionError::from)?;
    if &transaction.base_revision != document.revision() {
        return Err(EditSessionError::new(
            EditSessionErrorCode::StaleRevision,
            "Verification requires the transaction's exact base revision",
        ));
    }
    let (result, receipt) = document
        .apply(transaction)
        .map_err(EditSessionError::from)?;
    if result.source_bytes() != output {
        return Err(EditSessionError::new(
            EditSessionErrorCode::VerificationFailed,
            "Replayed slides transaction does not reproduce the recorded output",
        ));
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::super::{
        SlidesAnchor, SlidesDocument, SlidesErrorKind, SlidesOperation, SlidesTransaction, LIMITS,
    };
    use super::*;
    use glass_opc::Package;

    const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");

    fn document() -> SlidesDocument {
        SlidesDocument::open(REPORT.to_vec()).unwrap()
    }

    fn text_anchor(document: &SlidesDocument) -> SlidesAnchor {
        document
            .descriptor()
            .slides
            .iter()
            .flat_map(|slide| &slide.shapes)
            .find(|shape| shape.editable_text)
            .expect("fixture has editable text")
            .anchor
            .clone()
    }

    fn transaction(
        session: &SlidesSession,
        anchor: &SlidesAnchor,
        text: &str,
    ) -> SlidesTransaction {
        let document = session.document().unwrap();
        SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: Some("session test".into()),
            edits: vec![SlidesOperation::SetText {
                anchor: anchor.clone(),
                text: text.into(),
            }],
        }
    }

    /// Admit only while the retained cost of the new document plus the
    /// receipt metadata fits the host's byte budget.
    fn admit_within(
        budget: u64,
    ) -> impl Fn(&SlidesDocument, &SlidesEditReceipt) -> Result<(), EditSessionError> {
        move |document, receipt| {
            let cost = document.byte_len().saturating_add(receipt.metadata_bytes()) as u64;
            if cost <= budget {
                Ok(())
            } else {
                Err(EditSessionError::new(
                    EditSessionErrorCode::ResourceLimit,
                    format!("host byte budget exceeded: {cost} > {budget}"),
                ))
            }
        }
    }

    #[test]
    fn apply_if_admits_within_budget_and_tracks_history() {
        let mut session = SlidesSession::new(document(), EditSessionLimits::default()).unwrap();
        let anchor = text_anchor(session.document().unwrap());
        let original = session.document().unwrap().source_bytes().to_vec();

        let receipt = session
            .apply_if(
                &transaction(&session, &anchor, "Admitted"),
                admit_within(u64::MAX),
            )
            .unwrap();
        assert!(receipt.verification_passed());
        assert_ne!(
            session.document().unwrap().source_bytes(),
            original.as_slice()
        );
        assert!(session.can_undo());

        // Undo restores the exact bytes; redo replays the admitted edit.
        let admitted = session.document().unwrap().source_bytes().to_vec();
        session.undo(&receipt.output_revision).unwrap();
        assert_eq!(
            session.document().unwrap().source_bytes(),
            original.as_slice()
        );
        assert!(session.can_redo());
        session.redo(&receipt.base_revision).unwrap();
        assert_eq!(
            session.document().unwrap().source_bytes(),
            admitted.as_slice()
        );
    }

    #[test]
    fn refused_admission_is_atomic_and_leaves_no_trace() {
        let mut session = SlidesSession::new(document(), EditSessionLimits::default()).unwrap();
        let anchor = text_anchor(session.document().unwrap());
        session
            .apply_if(
                &transaction(&session, &anchor, "One"),
                admit_within(u64::MAX),
            )
            .unwrap();
        let before = session.document().unwrap().source_bytes().to_vec();
        let events_before = session.events_after(0, 100).events.len();
        let retained_before = session.retained_bytes();

        // A zero budget refuses even a valid edit.
        let refused = session.apply_if(&transaction(&session, &anchor, "Two"), admit_within(0));
        assert_eq!(
            refused.unwrap_err().code,
            EditSessionErrorCode::ResourceLimit
        );

        // No commit, no Applied event, no retained growth, no redo residue.
        assert_eq!(
            session.document().unwrap().source_bytes(),
            before.as_slice()
        );
        assert_eq!(session.events_after(0, 100).events.len(), events_before);
        assert_eq!(session.retained_bytes(), retained_before);
        assert!(!session.can_redo());

        // The session still works afterwards.
        session
            .apply_if(
                &transaction(&session, &anchor, "Two"),
                admit_within(u64::MAX),
            )
            .unwrap();
        assert_ne!(
            session.document().unwrap().source_bytes(),
            before.as_slice()
        );
    }

    #[test]
    fn empty_transaction_is_refused_at_the_wire() {
        let document = document();
        let empty = SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![],
        };
        let error = document.apply(&empty).unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::RefusedEdit);
    }

    #[test]
    fn noop_transaction_is_refused_with_unchanged_session_state() {
        let mut session = SlidesSession::new(document(), EditSessionLimits::default()).unwrap();
        let before = session.document().unwrap().source_bytes().to_vec();
        let revision_before = session.document().unwrap().revision().clone();
        let retained_before = session.retained_bytes();
        let events_before = session.events_after(0, 100).events.len();

        // Setting the exact current text is a semantic no-op: the operation
        // is skipped, the part stays byte-identical, the effective-change
        // gate fails verification closed, and the session refuses before
        // anything commits.
        let anchor = text_anchor(session.document().unwrap());
        let current = session.document().unwrap().shape(&anchor).unwrap().text();
        let noop = SlidesTransaction {
            base_revision: revision_before.clone(),
            actor: Some("session test".into()),
            edits: vec![SlidesOperation::SetText {
                anchor,
                text: current,
            }],
        };
        let refused = session.apply_if(&noop, admit_within(u64::MAX));
        assert_eq!(
            refused.unwrap_err().code,
            EditSessionErrorCode::VerificationFailed
        );

        // Exact unchanged session state: same bytes and revision, no history,
        // no events, no retained transaction or receipt.
        assert_eq!(
            session.document().unwrap().source_bytes(),
            before.as_slice()
        );
        assert_eq!(session.document().unwrap().revision(), &revision_before);
        assert_eq!(session.retained_bytes(), retained_before);
        assert_eq!(session.events_after(0, 100).events.len(), events_before);
        assert!(!session.can_undo());
        assert!(!session.can_redo());
        assert!(session.last_transaction().is_none());
        assert!(session.last_receipt().is_none());
    }

    #[test]
    fn stale_transaction_is_refused_before_anything_commits() {
        let mut session = SlidesSession::new(document(), EditSessionLimits::default()).unwrap();
        let anchor = text_anchor(session.document().unwrap());
        let retained_before = session.retained_bytes();
        let events_before = session.events_after(0, 100).events.len();

        let mut stale = transaction(&session, &anchor, "Stale");
        stale.base_revision.content_hash = "tampered".into();
        let error = session.apply(&stale).unwrap_err();
        assert_eq!(error.code, EditSessionErrorCode::StaleRevision);

        assert_eq!(session.retained_bytes(), retained_before);
        assert_eq!(session.events_after(0, 100).events.len(), events_before);
        assert!(!session.can_undo());
        assert!(session.last_transaction().is_none());
        assert!(session.last_receipt().is_none());
    }

    #[test]
    fn typed_core_errors_survive_the_session_boundary() {
        let mut session = SlidesSession::new(document(), EditSessionLimits::default()).unwrap();
        let mut anchor = text_anchor(session.document().unwrap());
        anchor.shape_id = "no-such-shape".into();
        let error = session
            .apply(&transaction(&session, &anchor, "Nowhere"))
            .unwrap_err();
        // A stale anchor is a refused edit, not a generic failure, and its
        // message (naming the missing shape_id) crosses unchanged.
        assert_eq!(error.code, EditSessionErrorCode::EditRefused);
        assert!(error
            .message
            .contains(r#"No object with shape_id "no-such-shape""#));
    }

    #[test]
    fn replay_verification_round_trip() {
        let mut session = SlidesSession::new(document(), EditSessionLimits::default()).unwrap();
        let anchor = text_anchor(session.document().unwrap());
        let base = session.document().unwrap().source_bytes().to_vec();
        let transaction = transaction(&session, &anchor, "Replayed");
        let receipt = session.apply(&transaction).unwrap();
        let output = session.document().unwrap().source_bytes().to_vec();

        // The session retains base and transaction so a host can replay
        // without keeping a second copy of either.
        let retained_base = session
            .previous_document()
            .expect("base retained")
            .source_bytes()
            .to_vec();
        assert_eq!(retained_base, base);
        let replayed = verify_slides_transaction(
            retained_base,
            session.last_transaction().expect("transaction retained"),
            &output,
        )
        .unwrap();
        assert_eq!(replayed.output_revision, receipt.output_revision);

        // Replaying against the wrong bytes fails closed.
        assert_eq!(
            verify_slides_transaction(base.clone(), &transaction, &base)
                .unwrap_err()
                .code,
            EditSessionErrorCode::VerificationFailed
        );
        // A mismatched base revision is stale, not a replay failure.
        let mut other = transaction.clone();
        other.base_revision.content_hash = "other".into();
        assert_eq!(
            verify_slides_transaction(base, &other, &output)
                .unwrap_err()
                .code,
            EditSessionErrorCode::StaleRevision
        );
    }

    #[test]
    fn events_and_disposal_are_observable() {
        let mut session = SlidesSession::new(
            document(),
            EditSessionLimits {
                max_history_revisions: 1,
                max_history_bytes: usize::MAX,
                max_events: 2,
            },
        )
        .unwrap();
        let anchor = text_anchor(session.document().unwrap());
        session
            .apply(&transaction(&session, &anchor, "One"))
            .unwrap();
        let receipt = session
            .apply(&transaction(&session, &anchor, "Two"))
            .unwrap();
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
        assert_eq!(
            session.events_after(0, 10).events.last().unwrap().kind,
            EditSessionEventKind::Disposed
        );
    }

    #[test]
    fn layout_inventory_is_advertised() {
        let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
        assert!(
            !document.descriptor().layouts.is_empty(),
            "the report fixture must advertise at least one layout"
        );
        for layout in &document.descriptor().layouts {
            assert!(layout.part.starts_with("ppt/slideLayouts/"));
            assert!(!layout.name.is_empty());
            assert!(Package::open(REPORT, LIMITS)
                .unwrap()
                .has_part(&layout.part));
        }
    }
}
