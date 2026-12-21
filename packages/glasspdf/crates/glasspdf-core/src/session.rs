//! An edit session: one document's revisions with bounded undo and redo.
//!
//! A content-stream draw has no operation-level inverse, so undo does not
//! un-apply anything: the session keeps the bytes of every revision it can
//! return to and reopens them. Undo and redo therefore restore exact
//! revisions, byte for byte, and cost one open each. Applying after an undo
//! discards the revisions that were ahead, as every editor's redo does.
//!
//! What it keeps is bounded by [`PdfSessionLimits`]; past either limit the
//! oldest revisions are dropped and [`PdfEditSession::history_truncated`]
//! says so. Calls return [`PdfEvent`] values; there is no subscription.

use std::sync::Arc;

use serde::Serialize;

use super::verify::verify_with;
use super::{
    PdfDocument, PdfEditReceipt, PdfError, PdfErrorKind, PdfOperationKind, PdfRevision,
    PdfTransaction, PdfVerificationReport,
};

/// How much history one session keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfSessionLimits {
    /// Most transactions that can be undone in a row.
    pub max_history: usize,
    /// Most bytes of revisions kept, the current one included
    /// ([`PdfEditSession::retained_bytes`]). The current revision is always
    /// kept, even when it alone is larger.
    pub max_retained_bytes: u64,
}

impl Default for PdfSessionLimits {
    /// 32 undo steps within 128 MiB: GlassWork's reader registry budget
    /// for every resident document together (`RESIDENT_BUDGET_BYTES`, which
    /// a GlassWork test holds equal to this), so
    /// one session's history can never outgrow what the host already
    /// allows all its open readers. A host holding several sessions bounds
    /// them together, by passing each a share or by letting whole sessions
    /// go past a shared budget.
    fn default() -> Self {
        Self {
            max_history: 32,
            max_retained_bytes: 128 << 20,
        }
    }
}

/// What a session call changed, returned by value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum PdfEvent {
    /// A transaction made `revision` current, from `base_revision`.
    /// `dropped` counts the oldest revisions the limits then discarded.
    Applied {
        base_revision: PdfRevision,
        revision: PdfRevision,
        operations: Vec<PdfOperationKind>,
        dropped: usize,
    },
    /// Undo made `revision` current again, from `from`.
    Undone {
        from: PdfRevision,
        revision: PdfRevision,
    },
    /// Redo made `revision` current again, from `from`.
    Redone {
        from: PdfRevision,
        revision: PdfRevision,
    },
}

/// One kept revision: its bytes, and the transaction and receipt that made
/// it from the revision before (none for the session's first).
struct Frame {
    bytes: Arc<[u8]>,
    revision: PdfRevision,
    made_by: Option<(PdfTransaction, PdfEditReceipt)>,
}

/// One document's revisions and the transactions between them.
pub struct PdfEditSession {
    /// Oldest first; `frames[cursor]` is current, later ones are redoable.
    frames: Vec<Frame>,
    cursor: usize,
    /// The current revision, open. Shares `frames[cursor].bytes`.
    current: PdfDocument,
    limits: PdfSessionLimits,
    history_truncated: bool,
}

impl PdfEditSession {
    /// Start a session at `document`'s revision.
    pub fn new(document: PdfDocument, limits: PdfSessionLimits) -> Result<Self, PdfError> {
        let frame = Frame {
            bytes: document.shared_bytes()?,
            revision: document.revision()?.clone(),
            made_by: None,
        };
        Ok(Self {
            frames: vec![frame],
            cursor: 0,
            current: document,
            limits,
            history_truncated: false,
        })
    }

    pub fn current(&self) -> &PdfDocument {
        &self.current
    }

    /// Apply `transaction` to the current revision (its `base_revision`
    /// guard is checked against it), make the output current, and discard
    /// what redo could have restored. Nothing changes when it fails.
    pub fn apply(
        &mut self,
        transaction: &PdfTransaction,
    ) -> Result<(&PdfEditReceipt, PdfEvent), PdfError> {
        self.apply_if(transaction, |_, _| Ok(()))
    }

    /// [`apply`](Self::apply), committing only when `admit` accepts the
    /// output and its receipt: a host checks its own budgets (retained
    /// bytes across sessions, the size of the response it will send) here,
    /// before anything changes. A refusal leaves the session exactly as it
    /// was, like any failed apply.
    pub fn apply_if(
        &mut self,
        transaction: &PdfTransaction,
        admit: impl FnOnce(&PdfDocument, &PdfEditReceipt) -> Result<(), PdfError>,
    ) -> Result<(&PdfEditReceipt, PdfEvent), PdfError> {
        let (output, receipt) = self.current.apply(transaction)?;
        admit(&output, &receipt)?;
        let frame = Frame {
            bytes: output.shared_bytes()?,
            revision: receipt.output_revision.clone(),
            made_by: Some((transaction.clone(), receipt)),
        };
        self.frames.truncate(self.cursor + 1);
        self.frames.push(frame);
        self.cursor += 1;
        self.current = output;
        let dropped = self.trim();
        let frame = &self.frames[self.cursor];
        let (transaction, receipt) = frame.made_by.as_ref().expect("just applied");
        let event = PdfEvent::Applied {
            base_revision: receipt.base_revision.clone(),
            revision: frame.revision.clone(),
            operations: transaction.edits.iter().map(|edit| edit.kind()).collect(),
            dropped,
        };
        Ok((receipt, event))
    }

    /// Make the revision before the current one current again.
    pub fn undo(&mut self) -> Result<PdfEvent, PdfError> {
        if self.cursor == 0 {
            return Err(PdfError::invalid(if self.history_truncated {
                "Nothing left to undo: older revisions were dropped by the session's limits."
            } else {
                "Nothing to undo."
            }));
        }
        let from = self.frames[self.cursor].revision.clone();
        self.reopen(self.cursor - 1)?;
        Ok(PdfEvent::Undone {
            from,
            revision: self.frames[self.cursor].revision.clone(),
        })
    }

    /// Make the revision the last undo left current again.
    pub fn redo(&mut self) -> Result<PdfEvent, PdfError> {
        if self.cursor + 1 == self.frames.len() {
            return Err(PdfError::invalid("Nothing to redo."));
        }
        let from = self.frames[self.cursor].revision.clone();
        self.reopen(self.cursor + 1)?;
        Ok(PdfEvent::Redone {
            from,
            revision: self.frames[self.cursor].revision.clone(),
        })
    }

    /// Whether [`undo`](Self::undo) has a kept revision to return to.
    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    /// Whether [`redo`](Self::redo) has a revision an undo left behind.
    pub fn can_redo(&self) -> bool {
        self.cursor + 1 < self.frames.len()
    }

    /// Every kept revision, oldest first: those undo can reach, the
    /// current one, then those redo can reach.
    pub fn history(&self) -> Vec<PdfRevision> {
        self.frames
            .iter()
            .map(|frame| frame.revision.clone())
            .collect()
    }

    /// The bytes of every kept revision together, the current one included.
    /// The PDFium parse of the current revision is not counted: a host
    /// charges that as it charges any open document.
    pub fn retained_bytes(&self) -> u64 {
        self.frames
            .iter()
            .map(|frame| frame.bytes.len() as u64)
            .sum()
    }

    /// Whether the limits ever dropped a revision.
    pub fn history_truncated(&self) -> bool {
        self.history_truncated
    }

    /// The base bytes and transaction that made `revision`, for
    /// [`verify_transaction`](crate::verify_transaction); `None` when this
    /// session did not make it, or no longer keeps its base.
    pub fn replay_pair(&self, revision: &PdfRevision) -> Option<(&[u8], &PdfTransaction)> {
        let index = self
            .frames
            .iter()
            .position(|frame| &frame.revision == revision)?;
        let (transaction, _) = self.frames[index].made_by.as_ref()?;
        let base = self.frames.get(index.checked_sub(1)?)?;
        Some((&base.bytes, transaction))
    }

    /// The receipt of the transaction that made the current revision;
    /// `None` at the session's start and after an undo back to it.
    pub fn current_receipt(&self) -> Option<&PdfEditReceipt> {
        self.frames[self.cursor]
            .made_by
            .as_ref()
            .map(|(_, receipt)| receipt)
    }

    /// Re-verify the current revision the way
    /// [`verify_transaction`](crate::verify_transaction) does: replay the
    /// transaction that made it on the kept revision before it, then compare
    /// and re-check the current bytes. The replay and the re-reads of both
    /// outputs open with this session's password and hooks, so an encrypted
    /// document, and a `stamp_image` whose asset the hooks resolve,
    /// re-verify as they were applied, and a Stop reaches every read.
    /// `None` when no kept transaction made the current revision (the
    /// session's start, or its base was dropped by the limits).
    pub fn verify_current(&self) -> Result<Option<PdfVerificationReport>, PdfError> {
        let frame = &self.frames[self.cursor];
        let Some((transaction, _)) = frame.made_by.as_ref() else {
            return Ok(None);
        };
        let Some(base) = self.cursor.checked_sub(1).map(|index| &self.frames[index]) else {
            return Ok(None);
        };
        verify_with(
            &base.bytes,
            transaction,
            &frame.bytes,
            self.current.hooks().clone(),
            self.current.password().cloned(),
        )
        .map(Some)
    }

    fn reopen(&mut self, index: usize) -> Result<(), PdfError> {
        let frame = &self.frames[index];
        let document = PdfDocument::open_shared(
            frame.bytes.clone(),
            frame.revision.clone(),
            self.current.password().cloned(),
            self.current.hooks().clone(),
        )
        .map_err(|error| match error.kind {
            PdfErrorKind::BackendUnavailable | PdfErrorKind::Cancelled => error,
            _ => PdfError::backend(format!("A kept revision did not reopen: {error}")),
        })?;
        self.current = document;
        self.cursor = index;
        Ok(())
    }

    /// Drop the oldest revisions until both limits hold, never the current
    /// one. Returns how many were dropped.
    fn trim(&mut self) -> usize {
        let mut dropped = 0;
        while self.cursor > 0
            && (self.cursor > self.limits.max_history
                || self.retained_bytes() > self.limits.max_retained_bytes)
        {
            self.frames.remove(0);
            self.cursor -= 1;
            dropped += 1;
        }
        self.history_truncated |= dropped > 0;
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{pdfium_or_skip, representative_document, representative_edit};
    use crate::{
        verify_transaction, AnnotationOp, PdfOperation, PdfVerificationStatus, StickyNoteOp,
    };

    fn session(limits: PdfSessionLimits) -> Option<PdfEditSession> {
        let document = pdfium_or_skip(PdfDocument::open(representative_document()), "open")?;
        Some(PdfEditSession::new(document, limits).unwrap())
    }

    fn edit(kind: PdfOperationKind) -> PdfTransaction {
        PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![representative_edit(kind)],
        }
    }

    fn current_bytes(session: &PdfEditSession) -> Vec<u8> {
        session.current().bytes().unwrap().into_owned()
    }

    /// Two applies, two undos, two redos: each step lands on the exact
    /// revision, bytes and all, reports it as an event, and the retained
    /// byte count is the sum of the three revisions' sizes.
    #[test]
    fn undo_and_redo_restore_exact_revisions_and_count_exact_bytes() {
        let Some(mut session) = session(PdfSessionLimits::default()) else {
            return;
        };
        assert!(!session.can_undo() && !session.can_redo());
        let base = current_bytes(&session);
        let base_revision = PdfRevision::of(&base);
        let (_, applied) = session.apply(&edit(PdfOperationKind::Overlay)).unwrap();
        let first = current_bytes(&session);
        let first_revision = PdfRevision::of(&first);
        assert_eq!(
            applied,
            PdfEvent::Applied {
                base_revision: base_revision.clone(),
                revision: first_revision.clone(),
                operations: vec![PdfOperationKind::Overlay],
                dropped: 0,
            }
        );
        let (receipt, _) = session.apply(&edit(PdfOperationKind::Annotate)).unwrap();
        assert!(receipt.verification.passed);
        let second = current_bytes(&session);
        let second_revision = PdfRevision::of(&second);
        assert_eq!(
            session.history(),
            vec![
                base_revision.clone(),
                first_revision.clone(),
                second_revision.clone()
            ]
        );
        assert_eq!(
            session.retained_bytes(),
            (base.len() + first.len() + second.len()) as u64
        );

        assert_eq!(
            session.undo().unwrap(),
            PdfEvent::Undone {
                from: second_revision.clone(),
                revision: first_revision.clone(),
            }
        );
        assert_eq!(current_bytes(&session), first);
        assert_eq!(session.current().revision().unwrap(), &first_revision);
        session.undo().unwrap();
        assert_eq!(current_bytes(&session), base);
        assert!(!session.can_undo() && session.can_redo());
        assert_eq!(
            session.undo().unwrap_err().kind,
            PdfErrorKind::InvalidRequest
        );
        session.redo().unwrap();
        assert!(session.can_undo() && session.can_redo());
        assert_eq!(
            session.redo().unwrap(),
            PdfEvent::Redone {
                from: first_revision.clone(),
                revision: second_revision.clone(),
            }
        );
        assert_eq!(current_bytes(&session), second);
        assert!(session.can_undo() && !session.can_redo());
        assert_eq!(
            session.redo().unwrap_err().kind,
            PdfErrorKind::InvalidRequest
        );
        // Undo, then apply: what redo could have restored is gone.
        session.undo().unwrap();
        session.apply(&edit(PdfOperationKind::Rotate)).unwrap();
        let history = session.history();
        assert_eq!(history.len(), 3);
        assert_eq!(&history[..2], &[base_revision, first_revision]);
        assert!(!history.contains(&second_revision));
        assert!(!session.history_truncated());
    }

    /// Past `max_history` the oldest revision goes, and the session says so;
    /// a byte budget below two revisions keeps only the current one.
    #[test]
    fn the_limits_drop_the_oldest_revisions_and_say_so() {
        let Some(mut session) = session(PdfSessionLimits {
            max_history: 2,
            max_retained_bytes: u64::MAX,
        }) else {
            return;
        };
        let base = session.current().revision().unwrap().clone();
        for (index, kind) in [
            PdfOperationKind::Overlay,
            PdfOperationKind::Annotate,
            PdfOperationKind::FillForm,
        ]
        .into_iter()
        .enumerate()
        {
            let (_, event) = session.apply(&edit(kind)).unwrap();
            let PdfEvent::Applied { dropped, .. } = event else {
                panic!("{event:?}");
            };
            assert_eq!(dropped, usize::from(index == 2), "apply {index}");
        }
        assert!(session.history_truncated());
        assert_eq!(session.history().len(), 3);
        assert!(!session.history().contains(&base));
        session.undo().unwrap();
        session.undo().unwrap();
        let error = session.undo().unwrap_err();
        assert!(error.message.contains("dropped"), "{error}");

        let Some(mut tight) = session_with_budget_for_one() else {
            return;
        };
        let (_, event) = tight.apply(&edit(PdfOperationKind::Overlay)).unwrap();
        assert!(
            matches!(event, PdfEvent::Applied { dropped: 1, .. }),
            "{event:?}"
        );
        assert_eq!(tight.history().len(), 1);
        assert_eq!(tight.retained_bytes(), current_bytes(&tight).len() as u64);
        assert!(tight.history_truncated());
    }

    fn session_with_budget_for_one() -> Option<PdfEditSession> {
        session(PdfSessionLimits {
            max_history: 32,
            max_retained_bytes: representative_document().len() as u64 + 1,
        })
    }

    /// What the session made, it can hand back for re-verification: the
    /// base bytes and transaction of a revision verify its bytes as passed.
    #[test]
    fn a_session_revision_reverifies_from_its_replay_pair() {
        let Some(mut session) = session(PdfSessionLimits::default()) else {
            return;
        };
        let base = session.current().revision().unwrap().clone();
        assert!(
            session.replay_pair(&base).is_none(),
            "the start has no base"
        );
        session.apply(&edit(PdfOperationKind::Annotate)).unwrap();
        let revision = session.current().revision().unwrap().clone();
        let output = current_bytes(&session);
        let (base_bytes, transaction) = session.replay_pair(&revision).unwrap();
        assert_eq!(PdfRevision::of(base_bytes), base);
        let report = verify_transaction(base_bytes, transaction, &output).unwrap();
        assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
    }

    /// An `admit` refusal is a failed apply: the session keeps its
    /// revision, history, bytes and receipt, and the next apply works.
    #[test]
    fn a_refused_admission_changes_nothing() {
        let Some(mut session) = session(PdfSessionLimits::default()) else {
            return;
        };
        session.apply(&edit(PdfOperationKind::Overlay)).unwrap();
        let before = (
            session.history(),
            session.retained_bytes(),
            current_bytes(&session),
            session
                .current_receipt()
                .map(|receipt| receipt.output_revision.clone()),
        );
        let mut offered = None;
        let error = session
            .apply_if(&edit(PdfOperationKind::Annotate), |output, receipt| {
                offered = Some((output.revision()?.clone(), receipt.output_revision.clone()));
                Err(PdfError::new(PdfErrorKind::LimitExceeded, "host budget"))
            })
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::LimitExceeded);
        let (output, receipt) = offered.expect("admit saw the output");
        assert_eq!(
            output, receipt,
            "admit is shown the output its receipt names"
        );
        let after = (
            session.history(),
            session.retained_bytes(),
            current_bytes(&session),
            session
                .current_receipt()
                .map(|receipt| receipt.output_revision.clone()),
        );
        assert_eq!(before, after);
        assert!(!session.history().contains(&output));
        session.apply(&edit(PdfOperationKind::Annotate)).unwrap();
        assert_eq!(session.history().len(), 3);
    }

    /// A document opened with the host's password re-verifies through its
    /// session, which replays with that password; the password-less
    /// `verify_transaction` cannot even open the base. The session's start
    /// has nothing to replay and no receipt.
    #[test]
    fn verify_current_replays_an_encrypted_document_with_its_password() {
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/pdf/generated/encrypted-user.pdf"),
        )
        .unwrap();
        let password = crate::PdfPassword::new("glasspdf".to_string()).unwrap();
        let Some(document) = pdfium_or_skip(
            PdfDocument::open_with_password(bytes, password, Arc::new(crate::SystemHooks)),
            "open encrypted-user.pdf",
        ) else {
            return;
        };
        let mut session = PdfEditSession::new(document, PdfSessionLimits::default()).unwrap();
        assert!(session.verify_current().unwrap().is_none());
        assert!(session.current_receipt().is_none());
        let note = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![PdfOperation::Annotate {
                annotations: vec![AnnotationOp::StickyNote(StickyNoteOp {
                    page: 1,
                    // The probe's page is 300 x 400 points.
                    at: [200.0, 100.0],
                    contents: "Encrypted note".to_string(),
                    author: "Session".to_string(),
                    color: [255, 220, 60],
                })],
            }],
        };
        session.apply(&note).unwrap();
        let report = session
            .verify_current()
            .unwrap()
            .expect("an edit to replay");
        assert_eq!(report.status, PdfVerificationStatus::Passed, "{report:#?}");
        assert_eq!(
            session.current_receipt().unwrap().output_revision,
            *session.current().revision().unwrap()
        );
        let revision = session.current().revision().unwrap().clone();
        let (base, transaction) = session.replay_pair(&revision).unwrap();
        let error = verify_transaction(base, transaction, &current_bytes(&session)).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::PasswordRequired, "{error}");
    }
}
