//! Agent hook system (Commit 4 of the SDK-ideas push).
//!
//! Adopts the SDK pattern of named lifecycle events the embedding
//! application can plug into. A hook is an `async fn` that receives a
//! `HookEvent` and returns a `HookOutcome` — Continue (default),
//! DenyTool (short-circuit; the agent gets a structured rejection
//! result), ModifyInput (rewrite the tool's input parameters), or
//! ModifyToolResult (rewrite the already-produced tool result).
//!
//! Hooks fire at the same gate points where the critic runs today,
//! but earlier in the pipeline so they're a deterministic pre-filter:
//! a registered `PreToolUse` hook that denies a tool prevents the
//! critic from being called and prevents the executor from running
//! the tool. This is faster (no LLM call) and more reliable (a hook
//! is deterministic; a critic-LLM verdict is probabilistic).
//!
//! Errors and panics in user-supplied hooks are caught and logged.
//! A misbehaving hook never crashes the run; the offending hook's
//! event is recorded in the trace as `HookOutcome::Continue` with an
//! error annotation.
//!
//! ## Examples of what hooks can do
//!
//! - **Workroom**: PreToolUse hook that requires extra confirmation for
//!   `git push origin main`.
//! - **Workroom**: PreToolUse hook that blocks `connector_execute`
//!   for Gmail recipients matching `*@board.com` without a separate
//!   approval.
//! - **Grounded Research**: PreToolUse hook that rejects any non-trusted-
//!   source web fetch.
//! - **All surfaces**: UserPromptSubmit hook that injects extra
//!   context into the prompt (e.g. "remember the merge freeze").
//!
//! For now, hooks register against the in-process Rust registry. A
//! Tauri-event bridge (so the frontend can register JS hooks) is
//! deliberately deferred to a follow-up commit. The in-process API
//! is the foundation; the frontend bridge wraps it.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// A point in the agent loop where hooks can run. New variants slot
/// in as later commits land — Commit 7 (subagents) adds `SubagentStart`
/// / `SubagentStop`; Commit 8 (auto-compaction) adds `PreCompact`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum HookEvent {
    /// Fired before each tool call, after approval but before
    /// `tool.execute()`. Hooks see the resolved tool name and the
    /// input the executor is about to send. Returning DenyTool short-
    /// circuits — the tool never runs.
    PreToolUse {
        tool_name: String,
        tool_input: serde_json::Value,
    },
    /// Fired after each tool call returns. Hooks see the result and
    /// can record audit entries / forward to external systems / redact
    /// output / shape artifact metadata. DenyTool / ModifyInput are
    /// ignored at this stage (the tool already ran); ModifyToolResult
    /// is honoured.
    PostToolUse {
        tool_name: String,
        tool_input: serde_json::Value,
        tool_result: String,
        success: bool,
    },
    /// Fired when the user submits a prompt to the agent. Hooks can
    /// return ModifyInput to rewrite the prompt before the planner
    /// sees it (e.g. inject project-specific guardrails).
    UserPromptSubmit { prompt: String },
    /// Fired before the executor compacts its working history (Commit
    /// 8 of the SDK-ideas push). Use this to archive the soon-to-be-
    /// summarised messages to durable storage before the in-memory
    /// representation collapses to a single summary. Only Continue is
    /// honoured at this stage — DenyTool / ModifyInput are no-ops.
    PreCompact {
        message_count_before: usize,
        estimated_tokens_before: usize,
    },
}

/// What a hook returns.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum HookOutcome {
    /// Default: continue the loop unchanged.
    Continue,
    /// Block this tool call. The executor records the denial as the
    /// step result and the agent typically tries another approach.
    DenyTool { reason: String },
    /// Replace the tool input with a new JSON value. Useful for
    /// hooks that want to redact / transform parameters before the
    /// tool runs.
    ModifyInput { new_input: serde_json::Value },
    /// Replace the tool result after execution. This gives extensions
    /// an `afterToolCall`-style seam for redaction and bookkeeping
    /// without letting them bypass the pre-tool gate.
    ModifyToolResult {
        new_result: String,
        success: Option<bool>,
    },
}

impl HookOutcome {
    pub fn is_continue(&self) -> bool {
        matches!(self, HookOutcome::Continue)
    }
}

/// Context carried alongside every hook event. Lets hooks make
/// project- or session-aware decisions without us threading every
/// state field through the event payload itself.
#[derive(Debug, Clone)]
pub struct HookContext {
    pub session_id: String,
    pub project_id: Option<String>,
    pub working_directory: Option<String>,
}

/// Trait every hook implements. Async because frontend-bridged hooks
/// (Tauri event roundtrip) need to await; pure-Rust hooks just
/// `async {}` over a sync body.
#[async_trait]
pub trait Hook: Send + Sync {
    /// Stable name for tracing / audit logs. Must be unique per
    /// registry, since the registry uses it to record outcomes.
    fn name(&self) -> &str;

    /// Invoked with the event. Implementations should be fast — for
    /// LLM-backed hooks consider running them async out-of-band and
    /// returning Continue here.
    async fn handle(&self, event: &HookEvent, ctx: &HookContext) -> HookOutcome;
}

/// Recorded in `StepTrace.hook_outcomes` so the run trace shows
/// which hooks fired and what they returned.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookOutcomeRecord {
    pub hook_name: String,
    pub event_kind: String,
    pub outcome: HookOutcome,
    pub error: Option<String>,
}

/// A list of hooks the executor consults at each lifecycle event.
/// Hooks fire in registration order; the first non-Continue outcome
/// short-circuits subsequent hooks for that event (the SDK's
/// "first-match-wins" pattern).
#[derive(Default)]
pub struct HookRegistry {
    hooks: Vec<Box<dyn Hook>>,
}

impl HookRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_hook(mut self, hook: Box<dyn Hook>) -> Self {
        self.hooks.push(hook);
        self
    }

    pub fn register(&mut self, hook: Box<dyn Hook>) {
        self.hooks.push(hook);
    }

    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// Fire hooks for `event` in registration order. Returns
    /// `(outcome, records)`: the effective outcome (the first non-
    /// Continue or `Continue` if everyone passed), plus a list of all
    /// hook outcomes for tracing. A hook that panics is caught and
    /// recorded with `error = Some(...)`; the loop continues.
    pub async fn fire(
        &self,
        event: &HookEvent,
        ctx: &HookContext,
    ) -> (HookOutcome, Vec<HookOutcomeRecord>) {
        let mut records = Vec::with_capacity(self.hooks.len());
        let mut effective = HookOutcome::Continue;

        for hook in &self.hooks {
            // Catch panics so a misbehaving user-supplied hook can't
            // crash the agent run. A hook that errored is recorded
            // and the loop continues.
            let result = std::panic::AssertUnwindSafe(hook.handle(event, ctx));
            let outcome = match futures::FutureExt::catch_unwind(result).await {
                Ok(o) => o,
                Err(panic) => {
                    let msg = panic_message(&panic);
                    tracing::warn!(
                        target: "agent::hooks",
                        "hook '{}' panicked: {msg}",
                        hook.name()
                    );
                    records.push(HookOutcomeRecord {
                        hook_name: hook.name().to_string(),
                        event_kind: event_kind(event).to_string(),
                        outcome: HookOutcome::Continue,
                        error: Some(msg),
                    });
                    continue;
                }
            };

            let is_continue = outcome.is_continue();
            records.push(HookOutcomeRecord {
                hook_name: hook.name().to_string(),
                event_kind: event_kind(event).to_string(),
                outcome: outcome.clone(),
                error: None,
            });
            if !is_continue {
                effective = outcome;
                break;
            }
        }

        (effective, records)
    }
}

fn event_kind(event: &HookEvent) -> &'static str {
    match event {
        HookEvent::PreToolUse { .. } => "pre_tool_use",
        HookEvent::PostToolUse { .. } => "post_tool_use",
        HookEvent::UserPromptSubmit { .. } => "user_prompt_submit",
        HookEvent::PreCompact { .. } => "pre_compact",
    }
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "(non-string panic)".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AlwaysDeny;
    #[async_trait]
    impl Hook for AlwaysDeny {
        fn name(&self) -> &str {
            "always_deny"
        }
        async fn handle(&self, _event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            HookOutcome::DenyTool {
                reason: "test denial".to_string(),
            }
        }
    }

    struct AlwaysAllow;
    #[async_trait]
    impl Hook for AlwaysAllow {
        fn name(&self) -> &str {
            "always_allow"
        }
        async fn handle(&self, _event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            HookOutcome::Continue
        }
    }

    struct ModifyTo {
        replacement: serde_json::Value,
    }
    #[async_trait]
    impl Hook for ModifyTo {
        fn name(&self) -> &str {
            "modify_to"
        }
        async fn handle(&self, _event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            HookOutcome::ModifyInput {
                new_input: self.replacement.clone(),
            }
        }
    }

    struct PanickyHook;
    #[async_trait]
    impl Hook for PanickyHook {
        fn name(&self) -> &str {
            "panicky"
        }
        async fn handle(&self, _event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            panic!("hook on fire");
        }
    }

    fn ctx() -> HookContext {
        HookContext {
            session_id: "s1".into(),
            project_id: None,
            working_directory: None,
        }
    }

    fn pre_tool_event() -> HookEvent {
        HookEvent::PreToolUse {
            tool_name: "shell".into(),
            tool_input: serde_json::json!({"command": "ls"}),
        }
    }

    #[tokio::test]
    async fn empty_registry_returns_continue() {
        let r = HookRegistry::new();
        let (outcome, records) = r.fire(&pre_tool_event(), &ctx()).await;
        assert!(outcome.is_continue());
        assert!(records.is_empty());
    }

    #[tokio::test]
    async fn first_deny_short_circuits() {
        let r = HookRegistry::new()
            .with_hook(Box::new(AlwaysAllow))
            .with_hook(Box::new(AlwaysDeny))
            .with_hook(Box::new(AlwaysAllow));
        let (outcome, records) = r.fire(&pre_tool_event(), &ctx()).await;
        assert!(matches!(outcome, HookOutcome::DenyTool { .. }));
        // Three hooks registered but only two fired (the third was
        // short-circuited by the deny).
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].hook_name, "always_allow");
        assert_eq!(records[1].hook_name, "always_deny");
    }

    #[tokio::test]
    async fn modify_input_propagates() {
        let r = HookRegistry::new().with_hook(Box::new(ModifyTo {
            replacement: serde_json::json!({"command": "ls -la"}),
        }));
        let (outcome, _) = r.fire(&pre_tool_event(), &ctx()).await;
        match outcome {
            HookOutcome::ModifyInput { new_input } => {
                assert_eq!(new_input["command"], "ls -la");
            }
            other => panic!("expected ModifyInput, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn panic_is_caught_and_recorded() {
        let r = HookRegistry::new()
            .with_hook(Box::new(PanickyHook))
            .with_hook(Box::new(AlwaysDeny));
        let (outcome, records) = r.fire(&pre_tool_event(), &ctx()).await;
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].hook_name, "panicky");
        assert!(records[0].error.is_some());
        // PanickyHook recorded as Continue (after-catch); AlwaysDeny
        // still ran and produced the effective outcome.
        assert!(matches!(records[0].outcome, HookOutcome::Continue));
        assert!(matches!(outcome, HookOutcome::DenyTool { .. }));
    }
}
