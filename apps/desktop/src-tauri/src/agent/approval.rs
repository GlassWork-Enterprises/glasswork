//! # Approval gate — user confirmation for destructive operations
//!
//! Destructive operations (sending mail, pushing commits, deleting files
//! outside the per-task workspace, payment/charge tools, OAuth token mints)
//! require explicit user confirmation regardless of model confidence. This
//! is one of the targeted guards the minimalist core keeps alongside the
//! bash denylist, the PreToolUse hook, and artifact verifiers.
//!
//! ## Design
//!
//! The approval surface is abstracted behind the [`ApprovalGate`] trait so
//! the loop can be tested without a Tauri AppHandle. Production wires a
//! `TauriApprovalGate` that emits an event to the frontend, awaits the
//! user's decision via a `mpsc` channel, and (after approval) opens a
//! configurable **post-approval undo window** during which the user can
//! still cancel. The undo window logic lives inside the gate
//! implementation, not the loop — the loop just gets a final decision.
//!
//! ## Safety by default
//!
//! When `SimpleLoop` has no gate configured AND the model requests a
//! Destructive tool, the loop refuses to execute and returns a structured
//! error result to the model. This is the secure default — no gate, no
//! destructive actions, ever.
//!
//! ## Status
//!
//! v0 ships the trait, three test fixtures (`AutoApproveGate`,
//! `AutoDenyGate`, `ScriptedApprovalGate`), and the `SimpleLoop`
//! integration. The production `TauriApprovalGate` (frontend event +
//! mpsc receiver + undo window) lands in a follow-up commit once the
//! frontend approval modal is in place.

#![allow(dead_code)]

use super::types::ToolCategory;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// What the gate is being asked about. Everything the user needs to make
/// an informed decision is in here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub tool_name: String,
    pub tool_input: serde_json::Value,
    /// Human-readable description of what the tool will do. Sourced from
    /// the `Tool::side_effects()` declaration.
    pub side_effects: String,
    pub category: ToolCategory,
    pub session_id: String,
    /// Why the gate asks: the `ToolGateDecision::NeedsApproval` reason, the
    /// same text the run ledger records on `approval_requested`.
    pub reason: String,
}

/// What the gate returns.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ApprovalDecision {
    /// User approved. If they edited the input before approving, the new
    /// input is included; otherwise the loop uses the original input.
    Approved {
        edited_input: Option<serde_json::Value>,
    },
    /// The response could not be interpreted safely; no user denial is inferred.
    InvalidResponse { reason: String, edited: bool },
    /// User denied. The reason is fed back to the model as the tool result.
    Denied { reason: String },
    /// User didn't respond in time. The gate's timeout policy is its own
    /// concern; the loop treats Timeout as a soft denial.
    Timeout,
}

/// The approval surface the loop programs against.
#[async_trait]
pub trait ApprovalGate: Send + Sync {
    async fn request_approval(&self, request: ApprovalRequest) -> ApprovalDecision;
}

// ── Built-in test fixtures ────────────────────────────────────────

/// Test fixture that approves every request unchanged. Useful for tests
/// that need a destructive tool to actually run.
pub struct AutoApproveGate;

#[async_trait]
impl ApprovalGate for AutoApproveGate {
    async fn request_approval(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approved { edited_input: None }
    }
}

/// Test fixture that denies every request with a fixed reason.
pub struct AutoDenyGate {
    reason: String,
}

impl AutoDenyGate {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl Default for AutoDenyGate {
    fn default() -> Self {
        Self {
            reason: "auto-deny test gate".to_string(),
        }
    }
}

#[async_trait]
impl ApprovalGate for AutoDenyGate {
    async fn request_approval(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Denied {
            reason: self.reason.clone(),
        }
    }
}

/// Test fixture that returns a pre-scripted sequence of decisions and
/// records every request it received for assertion. The Nth call to
/// `request_approval` returns the Nth scripted decision; if the script
/// runs out, defaults to `Timeout`.
pub struct ScriptedApprovalGate {
    decisions: parking_lot::Mutex<std::collections::VecDeque<ApprovalDecision>>,
    requests: parking_lot::Mutex<Vec<ApprovalRequest>>,
}

impl ScriptedApprovalGate {
    pub fn new(decisions: Vec<ApprovalDecision>) -> Self {
        Self {
            decisions: parking_lot::Mutex::new(decisions.into()),
            requests: parking_lot::Mutex::new(Vec::new()),
        }
    }

    /// All requests the gate has been asked about, in call order.
    pub fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().clone()
    }
}

#[async_trait]
impl ApprovalGate for ScriptedApprovalGate {
    async fn request_approval(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().push(request);
        self.decisions
            .lock()
            .pop_front()
            .unwrap_or(ApprovalDecision::Timeout)
    }
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_request() -> ApprovalRequest {
        ApprovalRequest {
            tool_name: "shell".to_string(),
            tool_input: serde_json::json!({ "command": "rm -rf /tmp/foo" }),
            side_effects: "Deletes files".to_string(),
            category: ToolCategory::Destructive,
            session_id: "test".to_string(),
            reason: "destructive tool call".to_string(),
        }
    }

    #[tokio::test]
    async fn auto_approve_returns_approved() {
        let gate = AutoApproveGate;
        let decision = gate.request_approval(make_request()).await;
        assert!(matches!(
            decision,
            ApprovalDecision::Approved { edited_input: None }
        ));
    }

    #[tokio::test]
    async fn auto_deny_returns_denied_with_reason() {
        let gate = AutoDenyGate::new("nope");
        let decision = gate.request_approval(make_request()).await;
        match decision {
            ApprovalDecision::Denied { reason } => assert_eq!(reason, "nope"),
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn scripted_returns_decisions_in_order_then_timeout() {
        let gate = ScriptedApprovalGate::new(vec![
            ApprovalDecision::Approved {
                edited_input: Some(serde_json::json!({ "command": "ls" })),
            },
            ApprovalDecision::Denied {
                reason: "second time".to_string(),
            },
        ]);
        let d1 = gate.request_approval(make_request()).await;
        assert!(matches!(d1, ApprovalDecision::Approved { .. }));
        let d2 = gate.request_approval(make_request()).await;
        assert!(matches!(d2, ApprovalDecision::Denied { .. }));
        // Script exhausted — defaults to Timeout.
        let d3 = gate.request_approval(make_request()).await;
        assert!(matches!(d3, ApprovalDecision::Timeout));
        // All three requests recorded.
        assert_eq!(gate.requests().len(), 3);
    }

    /// TEXT_EDIT APPROVAL LOCK — the approval card reads a `text_edit` input's
    /// keys in TypeScript (`approvalInput.ts`), and nothing typed that
    /// boundary: the card read invented keys (`oldText`, `old_string`) and
    /// showed a replace as its path alone. `fixtures/approval/
    /// text_edit_inputs.json` holds one input per arm. This test checks every
    /// key the declared arms use against the tool's own schema and runs each
    /// input through the tool; `events.test.ts` feeds the same file to the
    /// card's reader. The `aliases` arms are spellings the parser takes but
    /// the schema does not advertise, so they skip the schema check and only
    /// run through the tool.
    #[tokio::test]
    async fn the_text_edit_approval_fixture_is_what_text_edit_takes() {
        use super::super::facades::TextEditTool;
        use super::super::tools::Tool;
        use crate::security::sandbox::FileSandbox;
        use serde_json::Value;

        fn assert_declared(input: &Value, schema: &Value, at: &str) {
            for (key, value) in input.as_object().expect("an input object") {
                let declared = schema["properties"].get(key).unwrap_or_else(|| {
                    panic!("fixture key '{at}{key}' is not in text_edit's schema: {schema}")
                });
                if value.is_object() {
                    assert_declared(value, declared, &format!("{at}{key}."));
                }
            }
        }

        let fixture: Value = serde_json::from_str(include_str!(
            "../../fixtures/approval/text_edit_inputs.json"
        ))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app_data = tempfile::tempdir().unwrap();
        let _app_data = crate::storage::run_results::test_app_data_dir::set(app_data.path());
        let tool = TextEditTool::new(
            std::sync::Arc::new(parking_lot::Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        );
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        std::fs::write(dir.path().join("notes/plan.md"), "Ship on Friday\n").unwrap();
        std::fs::write(dir.path().join("notes/alias.md"), "Ship on Friday\n").unwrap();

        for arm in ["replace", "replace_all", "content"] {
            let input = &fixture[arm];
            assert_declared(input, &tool.parameters_schema(), "");
            let result = tool.execute(input.clone()).await;
            assert!(result.success, "{arm}: {:?}", result.error);
        }
        assert_eq!(read("notes/plan.md"), "Ship on Tuesday\n");
        assert_eq!(read("notes/launch.md"), "# Launch notes\n");

        for alias in ["replacement", "replaceAll"] {
            let result = tool.execute(fixture["aliases"][alias].clone()).await;
            assert!(result.success, "aliases.{alias}: {:?}", result.error);
        }
        assert_eq!(read("notes/alias.md"), "Ship on Tuesday\n");
    }
}
