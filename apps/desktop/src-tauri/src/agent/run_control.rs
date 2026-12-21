//! Run bounds and evidence-based progress policy. Counts are optional job
//! constraints; interactive work has no implicit numerical task ceiling.
//! This module never retries tools or replays effects. It requests one model
//! recovery decision, then pauses if the same evidence/error recurs unchanged.
use std::collections::VecDeque;

/// A tool declares waiting through its trusted contract, never model prose.
/// Polling is not evidence of a loop; cancellation and job bounds still apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolProgress {
    Evidence,
    /// Trusted tool receipt confirms changed content/state, not write permission.
    Changed,
    Waiting,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgressAction {
    Continue,
    Recover,
    Pause,
}
const RECENT_OBSERVATIONS: usize = 16;
// Two repeats after the first observation: recover on result three.
const RECOVERY_AFTER: u32 = 2;
pub(crate) const RECOVERY_GUIDANCE: &str = "GlassWork progress check: the same operation has repeatedly returned unchanged evidence or the same error. Use this recovery opportunity to change strategy, inspect the specific blocker, or report unfinished work. Do not repeat a mutation whose effects are unknown. Another identical non-progress result will pause this run; a completed task still requires evidence.";
pub(crate) const PAUSE_MESSAGE: &str = "Run paused: the same evidence or error recurred after a progress recovery request. Work already saved is retained; effects without receipts remain unconfirmed. The task is incomplete. Review the blocker and send a follow-up in this thread to continue only unfinished work; do not replay prior mutations blindly.";

#[derive(Default)]
pub(crate) struct RunControl {
    max_turns: u32,
    max_tools: Option<u32>,
    tools: u32,
    tool_limit_hit: bool,
    recent: VecDeque<(String, String)>,
    unchanged: u32,
    paused: bool,
}
impl RunControl {
    pub(crate) fn reset(&mut self, max_turns: u32, max_tools: Option<u32>) {
        *self = Self {
            max_turns,
            max_tools,
            ..Self::default()
        };
    }
    pub(crate) fn turn_allowed(&self, completed: u32) -> bool {
        self.max_turns == 0 || completed < self.max_turns
    }
    pub(crate) fn tool_limit_hit(&self) -> bool {
        self.tool_limit_hit
    }
    pub(crate) fn admit_tool(&mut self) -> Result<(), u32> {
        if let Some(limit) = self.max_tools.filter(|limit| self.tools >= *limit) {
            self.tool_limit_hit = true;
            return Err(limit);
        }
        self.tools = self.tools.saturating_add(1);
        Ok(())
    }
    pub(crate) fn paused(&self) -> bool {
        self.paused
    }
    /// Fingerprint includes tool, invocation and raw result. Changed evidence
    /// for the same invocation invalidates earlier observations. Successful
    /// mutations reset the epoch; failures never establish changed state.
    pub(crate) fn observe(
        &mut self,
        invocation: String,
        result: String,
        success: bool,
        progress: ToolProgress,
    ) -> ProgressAction {
        if self.paused {
            return ProgressAction::Pause;
        }
        if success && progress != ToolProgress::Evidence {
            self.unchanged = 0;
            if progress == ToolProgress::Changed {
                self.recent.clear();
            }
            return ProgressAction::Continue;
        }
        // Changing timestamps, retry counters or prose in an unsuccessful
        // result do not establish progress. A changed invocation, a successful
        // read of new evidence, or a verified mutation can still recover.
        let result = if success {
            result
        } else {
            "unsuccessful".into()
        };
        let known = self
            .recent
            .iter()
            .any(|(input, output)| input == &invocation && output == &result);
        if known {
            self.unchanged = self.unchanged.saturating_add(1);
        } else {
            // New evidence is actual progress even when no file was written.
            // Keep the known set so small A/B cycles still become visible.
            self.unchanged = 0;
            self.recent.retain(|(input, _)| input != &invocation);
            if self.recent.len() == RECENT_OBSERVATIONS {
                self.recent.pop_front();
            }
            self.recent.push_back((invocation, result));
        }
        let count = self.unchanged;
        if count > RECOVERY_AFTER {
            self.paused = true;
            ProgressAction::Pause
        } else if count == RECOVERY_AFTER {
            ProgressAction::Recover
        } else {
            ProgressAction::Continue
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn productive_work_has_no_implicit_forty_call_or_turn_cutoff() {
        let mut c = RunControl::default();
        for n in 0..200 {
            assert!(c.turn_allowed(n));
            assert!(c.admit_tool().is_ok());
            assert_eq!(
                c.observe(
                    n.to_string(),
                    "evidence".into(),
                    true,
                    ToolProgress::Evidence
                ),
                ProgressAction::Continue
            );
        }
    }
    #[test]
    fn bounded_jobs_still_stop_at_explicit_limits() {
        let mut c = RunControl::default();
        c.reset(40, Some(120));
        assert!(c.turn_allowed(39));
        assert!(!c.turn_allowed(40));
        for _ in 0..120 {
            assert!(c.admit_tool().is_ok());
        }
        assert_eq!(c.admit_tool(), Err(120));
        assert!(c.tool_limit_hit());
    }
    #[test]
    fn unchanged_evidence_and_errors_get_one_recovery_then_pause() {
        for success in [true, false] {
            let mut c = RunControl::default();
            for expected in [
                ProgressAction::Continue,
                ProgressAction::Continue,
                ProgressAction::Recover,
                ProgressAction::Pause,
            ] {
                assert_eq!(
                    c.observe(
                        "input".into(),
                        "same".into(),
                        success,
                        ToolProgress::Evidence
                    ),
                    expected
                );
            }
            assert!(c.paused());
        }
    }
    #[test]
    fn changing_failure_diagnostics_do_not_buy_unbounded_retries() {
        let mut c = RunControl::default();
        for (n, expected) in [
            ProgressAction::Continue,
            ProgressAction::Continue,
            ProgressAction::Recover,
            ProgressAction::Pause,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                c.observe(
                    "same invocation".into(),
                    format!("attempt {n}, time {}, different diagnostic", n * 17),
                    false,
                    ToolProgress::Evidence
                ),
                expected
            );
        }
    }
    #[test]
    fn changed_state_and_declared_waiting_are_not_loops() {
        let mut c = RunControl::default();
        for n in 0..200 {
            assert_eq!(
                c.observe("poll".into(), n.to_string(), true, ToolProgress::Evidence),
                ProgressAction::Continue
            );
            assert_eq!(
                c.observe("wait".into(), "pending".into(), true, ToolProgress::Waiting),
                ProgressAction::Continue
            );
        }
        assert!(!c.paused());
    }
    #[test]
    fn new_evidence_after_recovery_resets_stall_but_an_unchanged_cycle_pauses() {
        let mut c = RunControl::default();
        for _ in 0..3 {
            c.observe("a".into(), "1".into(), true, ToolProgress::Evidence);
        }
        assert_eq!(
            c.observe("b".into(), "2".into(), true, ToolProgress::Evidence),
            ProgressAction::Continue
        );
        assert_eq!(
            c.observe("a".into(), "1".into(), true, ToolProgress::Evidence),
            ProgressAction::Continue
        );
        assert_eq!(
            c.observe("b".into(), "2".into(), true, ToolProgress::Evidence),
            ProgressAction::Recover
        );
        assert_eq!(
            c.observe("a".into(), "1".into(), true, ToolProgress::Evidence),
            ProgressAction::Pause
        );
        assert!(c.recent.len() <= RECENT_OBSERVATIONS);
    }
    #[test]
    fn successful_noop_writes_get_one_recovery_then_pause() {
        for invocation in ["shell mkdir -p existing", "text_edit identical content"] {
            let mut c = RunControl::default();
            for expected in [
                ProgressAction::Continue,
                ProgressAction::Continue,
                ProgressAction::Recover,
                ProgressAction::Pause,
            ] {
                assert_eq!(
                    c.observe(
                        invocation.into(),
                        "success".into(),
                        true,
                        ToolProgress::Evidence
                    ),
                    expected
                );
            }
        }
    }
    #[test]
    fn verified_writes_and_changed_state_reads_continue() {
        let mut c = RunControl::default();
        for n in 0..100 {
            assert_eq!(
                c.observe(
                    "write with changed-content receipt".into(),
                    "saved".into(),
                    true,
                    ToolProgress::Changed
                ),
                ProgressAction::Continue
            );
            assert_eq!(
                c.observe("read".into(), n.to_string(), true, ToolProgress::Evidence),
                ProgressAction::Continue
            );
        }
    }
    #[test]
    fn mutation_and_explicit_new_run_reset_progress_but_failure_does_not() {
        let mut c = RunControl::default();
        for _ in 0..3 {
            c.observe("a".into(), "b".into(), true, ToolProgress::Evidence);
        }
        c.observe("write".into(), "ok".into(), true, ToolProgress::Changed);
        assert_eq!(
            c.observe("a".into(), "b".into(), true, ToolProgress::Evidence),
            ProgressAction::Continue
        );
        c.reset(0, None);
        assert!(!c.paused());
        assert_eq!(c.tools, 0);
    }
}
