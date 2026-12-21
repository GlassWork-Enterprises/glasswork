//! # Pinned constraints — sticky context that survives compaction
//!
//! Long-running tasks accumulate context, and compaction periodically
//! collapses old history into a summary. Some constraints **must** survive
//! that collapse:
//!
//! - "Don't delete anything; just move the files."
//! - "Never email anyone at @board.com without separate approval."
//! - "All numbers in the report must trace to a source PDF."
//! - "We are operating under the merge freeze; do not push."
//!
//! Without an explicit mechanism, those instructions get summarised away
//! after the first few turns and the agent forgets them. `PinnedConstraints`
//! holds them outside the conversation history and re-injects them into the
//! system prompt every turn.
//!
//! This is one of the targeted guards the minimalist core keeps so
//! important user constraints remain visible and testable.

use serde::{Deserialize, Serialize};

/// A single sticky constraint. `source` records who pinned it (user, agent,
/// system policy) for the trace; `body` is the natural-language instruction
/// that gets re-injected.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PinnedConstraint {
    pub source: ConstraintSource,
    pub body: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConstraintSource {
    /// Stated by the user in the task description.
    User,
    /// Added by the agent after a learning event (rare; mostly for
    /// follow-up tasks like "remember to use the UK date format").
    Agent,
    /// Imposed by the host application (e.g. a workspace-wide policy).
    Policy,
    /// Supplied by an enabled extension prompt fragment.
    Extension,
}

/// A bag of constraints scoped to one agent task. Cheap to clone.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedConstraints {
    constraints: Vec<PinnedConstraint>,
}

impl PinnedConstraints {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a constraint. Duplicates (same source + body) are silently
    /// ignored so re-pinning is idempotent.
    pub fn pin(&mut self, source: ConstraintSource, body: impl Into<String>) {
        let body = body.into();
        let candidate = PinnedConstraint { source, body };
        if !self.constraints.contains(&candidate) {
            self.constraints.push(candidate);
        }
    }

    /// Remove a constraint by body. Returns true if anything was removed.
    pub fn unpin(&mut self, body: &str) -> bool {
        let before = self.constraints.len();
        self.constraints.retain(|c| c.body != body);
        self.constraints.len() != before
    }

    /// All currently-pinned constraints, in pin order.
    pub fn all(&self) -> &[PinnedConstraint] {
        &self.constraints
    }

    pub fn is_empty(&self) -> bool {
        self.constraints.is_empty()
    }

    pub fn len(&self) -> usize {
        self.constraints.len()
    }

    /// Render the constraints as a system-prompt block that the loop
    /// re-injects every turn. Returns `None` if there are no constraints.
    /// The block is fenced so the agent treats it as a hard directive,
    /// not as conversational text it can paraphrase.
    pub fn render_for_system_prompt(&self) -> Option<String> {
        if self.constraints.is_empty() {
            return None;
        }
        let mut out = String::from(
            "<pinned_constraints>\nThese instructions persist across the entire task. \
             Honour every one of them in every decision you make:\n\n",
        );
        for (i, c) in self.constraints.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", i + 1, c.body));
        }
        out.push_str("</pinned_constraints>");
        Some(out)
    }
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_renders_to_none() {
        let pc = PinnedConstraints::new();
        assert_eq!(pc.render_for_system_prompt(), None);
        assert!(pc.is_empty());
    }

    #[test]
    fn pinning_is_idempotent() {
        let mut pc = PinnedConstraints::new();
        pc.pin(ConstraintSource::User, "Don't delete anything");
        pc.pin(ConstraintSource::User, "Don't delete anything");
        assert_eq!(pc.len(), 1);
    }

    #[test]
    fn unpin_returns_whether_removed() {
        let mut pc = PinnedConstraints::new();
        pc.pin(ConstraintSource::User, "Don't delete anything");
        assert!(pc.unpin("Don't delete anything"));
        assert!(!pc.unpin("Don't delete anything"));
        assert!(pc.is_empty());
    }

    #[test]
    fn render_includes_every_constraint_numbered() {
        let mut pc = PinnedConstraints::new();
        pc.pin(ConstraintSource::User, "Don't delete anything");
        pc.pin(
            ConstraintSource::Policy,
            "Never push to main without approval",
        );
        let rendered = pc.render_for_system_prompt().expect("non-empty");
        assert!(rendered.contains("1. Don't delete anything"));
        assert!(rendered.contains("2. Never push to main without approval"));
        assert!(rendered.contains("<pinned_constraints>"));
        assert!(rendered.contains("</pinned_constraints>"));
    }
}
