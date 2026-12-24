use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct RecordedLlmResult<T> {
    pub value: T,
    pub usage: Option<crate::llm::Usage>,
}

// ── Permission Mode ─────────────────────────────────────────────

/// Named modes that change how the executor gates tool calls.
///
/// One rule holds in EVERY mode and is not repeated per bullet: raw code
/// execution — a shell command or a Python script — never runs on a
/// mode's say-so. `ToolGate::evaluate_decision` narrows any `Allowed`
/// for it to an approval of that exact call, and to a denial in `Plan`
/// and `DontAsk`, which cannot ask
/// (`raw_execution_capability_requires_call_consent_in_every_mode`).
/// What a mode changes is how the bounded tools are gated.
///
/// - `Default`: existing behaviour — tool category + bash allowlist +
///   approval card govern. The ask position of the Glass Box switch
///   (`agent.askBeforeActing`) launches runs in this mode.
/// - `Auto`: the auto position of the Glass Box switch (product decision,
///   2026-08-12). The full gate pipeline runs, but the approval
///   junctures auto-allow for bounded tools — ledger writes, connector
///   reads, and file access outside the run's workspace included. What
///   still asks: every shell command and Python script (risky and
///   destructive shell included), a connector call that is not a known
///   read, and a call that reaches a workbook outside the run's earned
///   scope (the prompt-injection guards). What stays live: bash
///   deny rules, sandbox denials, trust `Never` policies, resource
///   deny rules, and the trust audit log.
///   Distinct from `Bypass`, which skips every bounded-tool juncture
///   but the two hard denials that hold in every mode: sandbox denials
///   and bash deny rules.
/// - `AcceptEdits`: the "I'm watching, don't ask me to confirm every
///   edit in this project" mode, and the posture a Code run launches
///   with when Auto-apply is on (`effective_permission_mode` also
///   clamps a Code run's `Auto` and `Bypass` to it). The gate promotes
///   ONE juncture, trust (`ToolGate::admit`), so what runs unprompted
///   is bounded tool calls: file edits inside the run's workspace, and
///   tools whose trust policy would otherwise ask. What still prompts:
///   every shell command and Python script, the everyday ones included
///   — package installs, `git commit`, `git push`, `curl -o`, output
///   redirects — as well as deletion, messaging sends, and the git
///   commands that discard work; a connector call that is not a known
///   read; a path OUTSIDE the workspace allowlist; and any tool call
///   whose category is `Destructive`. Hard denials — bash deny rules,
///   sandbox denials, trust `Never` — are untouched, as in every mode;
///   `Bypass` keeps the first two.
/// - `Plan`: only `Read`-category tools stay in the manifest
///   (`tool_registry::tool_visible_for_mode`) — the agent literally
///   can't request the rest — and the system prompt gains the
///   plan-mode contract (`profile_prompts::permission_mode_block`):
///   deliver a plan, never claim execution, end by telling the user
///   to use Implement to start execution. Used for "show me what you'd do"
///   runs. Plan is promptless by contract: `shell` and `python` are
///   `Write`-category and leave the manifest, and the gate DENIES
///   every shell command and Python script that reaches it anyway,
///   `ls` included, instead of asking.
/// - `DontAsk`: no approval prompt is ever shown, so every juncture
///   that would ask DENIES instead — every shell command and Python
///   script included, though both carry an `Auto` trust policy. What
///   still runs: bounded tools carrying an `Auto` trust policy
///   (`search`, `text_edit`, `todo_write`, `inspect`, `result_slice`),
///   and file access the sandbox allows outright — reads and writes
///   inside the run's workspace. For unattended agent runs where the
///   user has accepted that contract.
/// - `Bypass`: skips approval and trust prompts for bounded tools while
///   the sandbox's blocked-path protections and the user's bash deny
///   rules still apply. Shell commands and Python scripts still ask,
///   call by call. This is the typed form of the legacy `full_access`
///   run setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    #[serde(alias = "standard")]
    Default,
    Auto,
    AcceptEdits,
    Plan,
    /// The STRICTEST posture, not the loosest — read the name carefully.
    ///
    /// It does not mean "don't prompt me, just do it" (that is `Auto`). It
    /// means "never raise a prompt", and the gate honours that by turning
    /// every would-be approval into a DENIAL: see `tool_gate::decision`, where
    /// each juncture demotes `NeedsApproval` under this mode, and destructive
    /// tool calls are refused outright. It exists for surfaces with no
    /// approval UI to show — `generalChatService` sets it for Chat, which is
    /// correct and is why Chat cannot be talked into a destructive call.
    ///
    /// The variant is not renamed because the string is persisted in saved run
    /// configs and crosses the IPC boundary; a rename needs a serde alias and
    /// a migration, not a find-and-replace.
    DontAsk,
    #[serde(alias = "full_access")]
    Bypass,
}

impl PermissionMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "default" | "standard" => Some(Self::Default),
            "auto" => Some(Self::Auto),
            "accept_edits" | "acceptEdits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            "dont_ask" | "dontAsk" => Some(Self::DontAsk),
            "bypass" | "full_access" => Some(Self::Bypass),
            _ => None,
        }
    }
}

// ── Tool Manifest ──────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Read,
    Write,
    Destructive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolManifestEntry {
    pub name: String,
    pub category: ToolCategory,
    pub description: String,
    pub side_effects: String,
    pub parameters_schema: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct AgentApprovalDecision {
    /// The `requestId` of the approval card this decision answers.
    ///
    /// The gate used to take whatever decision arrived next on a shared
    /// channel, with nothing tying it to the request that prompted it, so a
    /// decision already queued from a double click or a retried card
    /// authorized the NEXT tool call instead.
    pub request_id: String,
    pub approved: bool,
    pub edited_input: Option<String>,
}

// ── Execution Plan ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub steps: Vec<PlanStep>,
    pub original_request: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub index: usize,
    pub tool_name: String,
    pub input_parameters: serde_json::Value,
    pub expected_output_type: String,
    pub success_criteria: String,
    #[serde(default)]
    pub depends_on: Vec<usize>,
}

// ── Critic Verdict ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CriticVerdict {
    pub approved: bool,
    pub confidence: u8,
    pub issues: Vec<String>,
    pub suggested_fix: Option<String>,
}

impl CriticVerdict {
    /// Convenience for a high-confidence approval with no issues.
    pub fn approve() -> Self {
        Self {
            approved: true,
            confidence: 95,
            issues: vec![],
            suggested_fix: None,
        }
    }

    /// Convenience for a rejection with a reason.
    pub fn reject(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            approved: false,
            confidence: 80,
            issues: vec![reason.clone()],
            suggested_fix: Some(reason),
        }
    }
}

// ── Execution Trace ────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInvocation {
    pub id: String,
    pub stage: String,
    pub role: String,
    pub provider_type: String,
    pub model: String,
    pub reason: String,
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub latency_ms: i64,
    /// Token usage and cost (when available from the provider response
    /// and the model is in our cost registry). Used by the budget-cap
    /// path; absent for providers that don't return usage or for
    /// custom models we don't have cost data for.
    #[serde(default)]
    pub tokens_input: Option<u32>,
    #[serde(default)]
    pub tokens_output: Option<u32>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl ModelInvocation {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        stage: impl Into<String>,
        role: impl Into<String>,
        provider_type: impl Into<String>,
        model: impl Into<String>,
        reason: impl Into<String>,
        success: bool,
        error: Option<String>,
        started_at: DateTime<Utc>,
        completed_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            stage: stage.into(),
            role: role.into(),
            provider_type: provider_type.into(),
            model: model.into(),
            reason: reason.into(),
            success,
            error,
            latency_ms: (completed_at - started_at).num_milliseconds(),
            started_at,
            completed_at,
            tokens_input: None,
            tokens_output: None,
            cost_usd: None,
        }
    }

    /// Attach token / cost data computed from a provider response.
    pub fn with_usage(
        mut self,
        tokens_input: u32,
        tokens_output: u32,
        cost_usd: Option<f64>,
    ) -> Self {
        self.tokens_input = Some(tokens_input);
        self.tokens_output = Some(tokens_output);
        self.cost_usd = cost_usd;
        self
    }
}

/// Outcome of a budget check. Returned alongside `ExecutionTrace` so
/// the UI knows whether the run halted normally or was capped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetStatus {
    #[default]
    Within,
    IterationsHit,
    BudgetHit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCandidate {
    pub id: String,
    pub label: String,
    pub provider_type: String,
    pub model: String,
    pub plan: Plan,
    pub generated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSelection {
    pub id: String,
    pub selected_plan_id: String,
    #[serde(default)]
    pub rejected_plan_ids: Vec<String>,
    pub rationale: String,
    #[serde(default)]
    pub merged_suggestions: Vec<String>,
    pub confidence: u8,
    pub reviewer_provider_type: String,
    pub reviewer_model: String,
    pub created_at: DateTime<Utc>,
}

impl PlanSelection {
    pub fn single(candidate: &PlanCandidate, reason: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            selected_plan_id: candidate.id.clone(),
            rejected_plan_ids: Vec::new(),
            rationale: reason.into(),
            merged_suggestions: Vec::new(),
            confidence: 100,
            reviewer_provider_type: "system".to_string(),
            reviewer_model: "single-plan-fallback".to_string(),
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRunFeedback {
    pub rating: String,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub estimated_cost_usd: f64,
}

impl RunUsage {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunStatus {
    Success,
    ErrorMaxIterations,
    ErrorBudget,
    ErrorDuringExecution,
    Rejected,
    Stopped,
    Unverified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunResult {
    pub status: AgentRunStatus,
    pub stop_reason: String,
    pub turns: u32,
    pub usage: RunUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsageEntry {
    pub category: String,
    pub label: String,
    pub estimated_tokens: u32,
    pub char_count: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsageSnapshot {
    pub entries: Vec<ContextUsageEntry>,
    pub estimated_tokens: u32,
    pub max_tokens: Option<u32>,
    pub utilization: Option<f32>,
    pub compacted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHookRecord {
    pub id: String,
    pub hook: String,
    pub action: String,
    pub summary: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionTrace {
    pub id: String,
    pub session_id: String,
    pub original_request: String,
    #[serde(default)]
    pub task_type: Option<String>,
    #[serde(default)]
    pub plan_candidates: Vec<PlanCandidate>,
    #[serde(default)]
    pub plan_selection: Option<PlanSelection>,
    #[serde(default)]
    pub model_invocations: Vec<ModelInvocation>,
    pub plan: Option<Plan>,
    pub plan_verdict: Option<CriticVerdict>,
    pub step_traces: Vec<StepTrace>,
    pub final_verdict: Option<CriticVerdict>,
    pub final_output: Option<String>,
    #[serde(default)]
    pub user_feedback: Option<UserRunFeedback>,
    #[serde(default)]
    pub run_result: Option<AgentRunResult>,
    #[serde(default)]
    pub usage: RunUsage,
    #[serde(default)]
    pub context_usage: Option<ContextUsageSnapshot>,
    #[serde(default)]
    pub hook_records: Vec<AgentHookRecord>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    /// Budget outcome (within / iterations-hit / budget-hit). Set by
    /// the executor when it halts a run at the configured cap.
    #[serde(default)]
    pub budget_status: BudgetStatus,
    /// When this trace is a subagent run, the parent run's session id.
    /// Empty for top-level runs. (Commit 7 of the SDK-ideas push.)
    #[serde(default)]
    pub parent_session_id: Option<String>,
    /// Trace IDs of subagent runs spawned from this trace. The full
    /// child traces live in their own `execution_traces` rows; this
    /// list lets the UI fetch them without scanning the whole table.
    #[serde(default)]
    pub children: Vec<String>,
    /// Compaction boundaries hit during this run (Commit 8 of the
    /// SDK-ideas push). Each entry records when the executor
    /// summarised a stretch of working history so the run was
    /// understandable retrospectively even though the in-memory
    /// transcript collapsed.
    #[serde(default)]
    pub compact_boundaries: Vec<CompactBoundary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactBoundary {
    pub at: DateTime<Utc>,
    pub messages_before: usize,
    pub messages_after: usize,
    pub tokens_before: usize,
    pub tokens_after: usize,
}

impl ExecutionTrace {
    pub fn new(session_id: &str, request: &str) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            original_request: request.to_string(),
            task_type: None,
            plan_candidates: Vec::new(),
            plan_selection: None,
            model_invocations: Vec::new(),
            plan: None,
            plan_verdict: None,
            step_traces: Vec::new(),
            final_verdict: None,
            final_output: None,
            user_feedback: None,
            run_result: None,
            usage: RunUsage::default(),
            context_usage: None,
            hook_records: Vec::new(),
            started_at: Utc::now(),
            completed_at: None,
            budget_status: BudgetStatus::Within,
            parent_session_id: None,
            children: Vec::new(),
            compact_boundaries: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepTrace {
    pub step_index: usize,
    pub tool_name: String,
    pub tool_input: serde_json::Value,
    #[serde(default)]
    pub pre_check_stage: Option<String>,
    pub pre_check: Option<CriticVerdict>,
    pub tool_result: Option<String>,
    pub tool_success: bool,
    #[serde(default)]
    pub post_check_stage: Option<String>,
    pub post_check: Option<CriticVerdict>,
    #[serde(default)]
    pub stuck_check: Option<CriticVerdict>,
    #[serde(default)]
    pub action_revisions: Vec<ActionRevision>,
    #[serde(default)]
    pub skipped_rubber_duck_checks: Vec<SkippedRubberDuckCheck>,
    pub retries: u32,
    pub user_confirmation: Option<UserConfirmation>,
    pub summary: Option<String>,
    /// Post-action verifications that ran after this step (typecheck, cargo check,
    /// link check, xlsx formula check, etc.). Attached here so the critic's
    /// post-execution review can see them and the UI can render them inline.
    #[serde(default)]
    pub verifications: Vec<VerificationResult>,
    /// Outcomes from any hooks that fired during this step (Commit 4
    /// of the SDK-ideas push). PreToolUse / PostToolUse / etc. each
    /// append a record here so the run history shows which hooks ran
    /// and what they returned.
    #[serde(default)]
    pub hook_outcomes: Vec<super::hooks::HookOutcomeRecord>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRevision {
    pub retry: u32,
    pub reason: String,
    pub previous_tool_name: String,
    pub previous_tool_input: serde_json::Value,
    pub revised_tool_name: String,
    pub revised_tool_input: serde_json::Value,
    pub critic_issues: Vec<String>,
    pub suggested_fix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedRubberDuckCheck {
    pub stage: String,
    pub reason: String,
}

// ── Post-action Verification ────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Passed,
    Failed,
    Skipped,
}

/// Result of an automatic verifier that ran after a tool action.
/// e.g. after a TypeScript file_write we auto-run `pnpm typecheck` and capture
/// the outcome here. Attached to `StepTrace.verifications` and emitted as
/// `agent:verification` so the UI can show what was checked and what passed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationResult {
    pub id: String,
    /// Kind of verifier: "typecheck" / "cargo_check" / "lint" / "link_check" /
    /// "screenshot" / "xlsx_formula" etc.
    pub kind: String,
    /// File path, URL, or other target this verifier checked.
    pub target: String,
    pub status: VerificationStatus,
    /// Human-readable one-line summary ("TypeScript passed", "3 broken links").
    pub summary: String,
    /// Truncated stdout/stderr or structured detail. Capped in the verifier.
    #[serde(default)]
    pub output: String,
    /// Path to a captured artefact (screenshot PNG, diff file, ...).
    #[serde(default)]
    pub artifact_path: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
}

impl VerificationResult {
    pub fn new(kind: &str, target: &str, started_at: DateTime<Utc>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            kind: kind.to_string(),
            target: target.to_string(),
            status: VerificationStatus::Skipped,
            summary: String::new(),
            output: String::new(),
            artifact_path: None,
            started_at,
            completed_at: started_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserConfirmation {
    pub was_required: bool,
    pub approved: bool,
    /// Set true when the user cancelled during the post-approval
    /// deferred-execution window (Commit 9: extended undo). The
    /// distinction matters for traces — a `cancelled_during_undo`
    /// approval was given but pulled back, vs. an `approved == false`
    /// where approval was refused outright.
    #[serde(default)]
    pub cancelled_during_undo: bool,
}

// ── Escalation ─────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalationPayload {
    pub reason: String,
    pub plan: Option<Plan>,
    pub critique: Option<CriticVerdict>,
    pub step_index: Option<usize>,
}
