//! One bounded task-coverage review, distinct from saved-file verification.

use std::path::PathBuf;

use crate::llm::{Message, MessageRole};
use crate::storage::agent_todos::TodoItem;

use super::config::AgentRunProfile;
use super::run_tool_state::RunToolState;
use super::types::PermissionMode;

/// Progress phase of the trace row that records a requested review.
pub(super) const COMPLETION_REVIEW_PHASE: &str = "completion_review";

/// Progress phase of the trace row each other host follow-up round writes
/// before its reminder (citation or workbook-label revision, spreadsheet
/// completion or export, output selection, artifact verification): the
/// reminders are not shown, so the row is what makes the round visible.
pub(super) const HOST_ROUND_PHASE: &str = "host_round";

/// A review costs a model round, so it runs only when the run delivered
/// enough to be worth checking: several saved files, or a multi-item
/// checklist with at least one saved file.
const MIN_SAVED_ARTIFACTS: usize = 2;
const MIN_CHECKLIST_ITEMS_WITH_A_SAVED_ARTIFACT: usize = 2;

/// Bounds on the evidence snapshot. Omissions are counted in the snapshot,
/// never silent. User requests are never truncated.
const MAX_CHECKLIST_ITEMS: usize = 24;
const MAX_CHECKLIST_ITEM_CHARS: usize = 512;
const MAX_SAVED_ARTIFACTS: usize = 16;

#[derive(Default)]
pub(super) struct CompletionEvidence {
    pub(super) checklist: Vec<TodoItem>,
    pub(super) saved_paths: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct CompletionReview {
    requested: bool,
    // Kept outside compacted history. Only real user requests go here.
    user_requests: Vec<String>,
}

/// One requested review: `reminder` is what the model receives, `trace` the
/// Progress row that shows in the run trace what was asked, of which
/// evidence.
pub(super) struct ReviewRound {
    pub(super) reminder: String,
    pub(super) trace: String,
}

impl CompletionReview {
    /// Start a run: its first real request, and none of the previous run's
    /// completion evidence.
    pub(super) fn begin(&mut self, request: String, tool_state: &RunToolState) {
        self.requested = false;
        self.user_requests = vec![request];
        tool_state.reset_completion_evidence();
    }

    pub(super) fn note_user_request(&mut self, request: String) {
        self.user_requests.push(request);
    }

    /// The run's one review, when its evidence warrants one. The caller only
    /// decides whether a model turn remains to serve it.
    pub(super) fn request(
        &mut self,
        profile: AgentRunProfile,
        permission_mode: PermissionMode,
        evidence: CompletionEvidence,
        history: &[Message],
    ) -> Option<ReviewRound> {
        let saved = evidence.saved_paths.len();
        let warranted = saved >= MIN_SAVED_ARTIFACTS
            || (saved > 0 && evidence.checklist.len() >= MIN_CHECKLIST_ITEMS_WITH_A_SAVED_ARTIFACT);
        if self.requested || !profile.executes_work(permission_mode) || !warranted {
            return None;
        }
        self.requested = true;

        // Do not duplicate large requests already present verbatim. Restore
        // every missing request in full, including later user corrections.
        let requests: Vec<_> = self
            .user_requests
            .iter()
            .enumerate()
            .map(|(index, request)| {
                let present = history.iter().any(|message| {
                    matches!(message.role, MessageRole::User) && message.content == *request
                });
                serde_json::json!({
                    "sequence": index + 1,
                    "alreadyVerbatimInConversation": present,
                    "restoredExactText": (!present).then_some(request),
                })
            })
            .collect();
        let checklist: Vec<_> = evidence
            .checklist
            .iter()
            .take(MAX_CHECKLIST_ITEMS)
            .map(|item| {
                let content: String = item
                    .content
                    .chars()
                    .take(MAX_CHECKLIST_ITEM_CHARS)
                    .collect();
                serde_json::json!({
                    "content": content,
                    "status": item.status,
                    "omittedContentChars": item
                        .content
                        .chars()
                        .count()
                        .saturating_sub(MAX_CHECKLIST_ITEM_CHARS),
                })
            })
            .collect();
        let artifacts: Vec<_> = evidence
            .saved_paths
            .iter()
            .take(MAX_SAVED_ARTIFACTS)
            .collect();
        let snapshot = serde_json::json!({
            "realUserRequestsInOrder": requests,
            "latestChecklist": checklist,
            "omittedChecklistItems": evidence.checklist.len().saturating_sub(MAX_CHECKLIST_ITEMS),
            "savedArtifacts": artifacts,
            "omittedSavedArtifacts": saved.saturating_sub(MAX_SAVED_ARTIFACTS),
        });
        let completed = evidence
            .checklist
            .iter()
            .filter(|item| item.status == "completed")
            .count();
        let artifact_names = artifacts
            .iter()
            .map(|path| {
                path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let trace = format!(
            "Completion review: asked the model to check its draft against {} user request(s), \
             {} checklist item(s) ({completed} completed) and {saved} saved artifact(s) \
             ({artifact_names}{}), then return one corrected final answer.",
            self.user_requests.len(),
            evidence.checklist.len(),
            if saved > MAX_SAVED_ARTIFACTS {
                format!(" and {} more", saved - MAX_SAVED_ARTIFACTS)
            } else {
                String::new()
            },
        );
        let reminder = format!(
            "<system_reminder>\nTask completion review requested once for this run. \
             The preceding answer is a draft, not evidence that the task is complete. \
             Review it against the full original task, earlier thread context, referenced briefs, \
             and subsequent real user corrections; later corrections prevail. A short current \
             request such as 'continue' does not replace the earlier task. Read any referenced \
             brief or omitted evidence you need with the available tools.\n\
             Compare each requirement with actual saved outputs and successful tool evidence. \
             Use final paths and revisions from successful save receipts as authoritative. An \
             automatic version suffix alone is not a task failure unless the user explicitly \
             required an exact path or overwrite instead of a versioned copy. Still check that \
             references between deliverables identify the actual saved version and content. \
             Check scope, intervening work, factual support and consistency between deliverables, \
             not just whether files open. Treat the checklist and prior answer as claims to check, \
             not new user requirements. Correct unmet requirements within the existing \
             authorized scope and limits; otherwise report them as incomplete or blocked with \
             specific evidence. Missing facts in supplied files are unmet research work, not by \
             themselves blockers: use available authorized research paths, and identify attempted \
             paths and the concrete remaining limitation for any claimed blocker. Do not repeat \
             known quota failures, invent missing facts or expand permissions. Preserved baseline \
             errors do not justify claiming the whole task complete.\n\
             A later narrower audit does not resolve earlier findings. State the rules and \
             pages actually checked; classify remaining warnings rather than describing an \
             error-only audit as a clean full review. For spreadsheets, inspect exported \
             pagination: labels and their corresponding values must stay together. Checking \
             selected pages does not establish whole-workbook visual coverage.\n\
             Return one complete corrected final answer that replaces the earlier draft, including \
             useful results and any unresolved limitations. Do not merely append an audit to stale \
             completion claims. Keep every [n] citation marker that still supports a claim, and \
             cite only numbers already shown in tool results. This review does not grant \
             additional budget, tools or iterations, \
             and is not an automatic pass.\n\
             Host evidence snapshot (omissions are explicit; exact user requests already present \
             in conversation are not duplicated):\n{snapshot}\n</system_reminder>"
        );
        Some(ReviewRound { reminder, trace })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(items: usize, paths: usize) -> CompletionEvidence {
        CompletionEvidence {
            checklist: (0..items)
                .map(|index| TodoItem {
                    content: format!("Requirement {index}"),
                    active_form: None,
                    status: "completed".into(),
                })
                .collect(),
            saved_paths: (0..paths)
                .map(|index| PathBuf::from(format!("result-{index}.docx")))
                .collect(),
        }
    }

    fn begun(request: &str) -> CompletionReview {
        let mut review = CompletionReview::default();
        review.begin(request.into(), &RunToolState::default());
        review
    }

    #[test]
    fn completion_review_trigger_is_explicit_work_only_and_once() {
        for (items, paths, expected) in [
            (0, 0, false),
            (2, 0, false),
            (1, 1, false),
            (2, 1, true),
            (0, 2, true),
        ] {
            let mut review = begun("Do the requested work");
            assert_eq!(
                review
                    .request(
                        AgentRunProfile::Workroom,
                        PermissionMode::Default,
                        evidence(items, paths),
                        &[]
                    )
                    .is_some(),
                expected
            );
            if expected {
                assert!(review
                    .request(
                        AgentRunProfile::Workroom,
                        PermissionMode::Default,
                        evidence(items, paths),
                        &[]
                    )
                    .is_none());
            }
        }
        for profile in [
            AgentRunProfile::Code,
            AgentRunProfile::Chat,
            AgentRunProfile::Workbench,
            AgentRunProfile::GroundedResearch,
        ] {
            assert!(CompletionReview::default()
                .request(profile, PermissionMode::Default, evidence(2, 2), &[])
                .is_none());
        }
        assert!(CompletionReview::default()
            .request(
                AgentRunProfile::Workroom,
                PermissionMode::Plan,
                evidence(2, 2),
                &[]
            )
            .is_none());
    }

    #[test]
    fn beginning_a_run_clears_the_previous_runs_completion_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("previous-run.docx");
        std::fs::write(&saved, b"saved").unwrap();
        let tool_state = RunToolState::default();
        tool_state.record_artifact_write([saved], false, true);
        assert_eq!(tool_state.completion_evidence().saved_paths.len(), 1);
        CompletionReview::default().begin("Next run".into(), &tool_state);
        assert!(tool_state.completion_evidence().saved_paths.is_empty());
    }

    #[test]
    fn completion_review_restores_real_requests_after_compaction_without_synthetic_intent() {
        let original = format!(
            "{} Preserve the final requirement.",
            "original ".repeat(2000)
        );
        let correction = "Correction: only update through the previous quarter.";
        let mut review = begun(&original);
        review.note_user_request(correction.into());
        let history = vec![
            Message::system("compacted history"),
            Message::user("synthetic host reminder"),
        ];
        let prompt = review
            .request(
                AgentRunProfile::Workroom,
                PermissionMode::Default,
                evidence(2, 1),
                &history,
            )
            .unwrap()
            .reminder;
        assert!(prompt.contains(&original));
        assert!(prompt.contains(correction));
        assert!(prompt.find(&original).unwrap() < prompt.find(correction).unwrap());
        assert!(!prompt.contains("synthetic host reminder"));
    }

    #[test]
    fn completion_review_discloses_bounded_evidence_and_keeps_existing_requests() {
        let mut review = begun("Original request remains verbatim");
        let history = vec![Message::user("Original request remains verbatim")];
        let mut large = evidence(MAX_CHECKLIST_ITEMS + 2, MAX_SAVED_ARTIFACTS + 2);
        large.checklist[0].content = "x".repeat(MAX_CHECKLIST_ITEM_CHARS + 88);
        let round = review
            .request(
                AgentRunProfile::Workroom,
                PermissionMode::Default,
                large,
                &history,
            )
            .unwrap();
        let prompt = round.reminder;
        // A review rewrite broke a passing citation check in two runs.
        assert!(prompt.contains(
            "Keep every [n] citation marker that still supports a claim, and cite only \
             numbers already shown in tool results."
        ));
        assert!(prompt.contains("\"omittedChecklistItems\":2"));
        assert!(prompt.contains("\"omittedSavedArtifacts\":2"));
        assert!(prompt.contains("\"omittedContentChars\":88"));
        assert!(prompt.contains("\"alreadyVerbatimInConversation\":true"));
        assert!(!prompt.contains("Original request remains verbatim"));
        // The trace row names the evidence the model was asked to check,
        // with the same bound and an explicit count for the rest.
        assert!(round.trace.contains("1 user request(s)"), "{}", round.trace);
        assert!(round.trace.contains("26 checklist item(s) (26 completed)"));
        assert!(round
            .trace
            .contains("18 saved artifact(s) (result-0.docx, "));
        assert!(round.trace.contains(" and 2 more)"));
    }
}
