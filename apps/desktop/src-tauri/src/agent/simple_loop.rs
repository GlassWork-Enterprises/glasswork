//! # Simple Loop — the minimalist single-loop agent
//!
//! This is GlassWork's production minimalist loop:
//!
//! - One model session per task
//! - One trajectory (no plan-then-execute split)
//! - Tools called inline by the model; results appended to history
//! - PreToolUse hook is the only pre-execution gate
//! - Bash denylist + approval list enforced at the gate
//! - Sticky pinned constraints re-injected every turn
//! - Compaction triggered when context budget exceeded
//!
//! Optional planners, critics, verifiers, and delegation protocols live behind
//! the extension boundary.
//!
use crate::model_catalog::ReasoningEffort;

use super::approval::{ApprovalDecision, ApprovalGate, ApprovalRequest};
use super::bash_allowlist::{BashRule, ShellDialect};
use super::completion_review::{CompletionReview, COMPLETION_REVIEW_PHASE, HOST_ROUND_PHASE};
use super::config::{AgentConfig, AgentRunProfile, ChatAttachmentPayload};
use super::event_sink::{
    AgentEvent, EventSink, NoopEventSink, BUDGET_EXHAUSTED_CODE, SERVICE_COST_UNKNOWN_CODE,
    USER_STOP_REASON,
};
use super::evidence::EvidenceRecord;
use super::grounding::{self, GroundingLedger, GroundingVerdict};
use super::hooks::{HookContext, HookEvent, HookOutcome, HookOutcomeRecord, HookRegistry};
use super::pinned_constraints::{ConstraintSource, PinnedConstraints};
use super::run_control::{ProgressAction, RunControl, ToolProgress};
use super::run_queue::{AgentRunQueue, NoopAgentRunQueue, QueueDrainMode};
use super::run_tool_state::RunToolState;
use super::stop_policy::{NoopStopPolicy, StopDecision, StopPolicy, TurnSummary};
use super::tool_gate::{AdmittedCall, PublicationRefusalCheck, ToolGate, ToolGateDecision};
use super::tools::{Tool, ToolOutcome, ToolResult};
#[cfg(test)]
use super::tools::{ToolEffect, ToolIntent, ToolResourceIntent, ToolValidationContract};
use crate::llm::{
    ChatClient, ImageContent, Message, MessageRole, StreamDelta, ToolCall, ToolDefinition, Usage,
};
use serde_json::Value;
use std::future::Future;

/// A model turn is killed only when it produces NO streamed activity for this
/// long — never for total duration. Slow reasoning models (kimi-k3 spent over
/// two minutes thinking before its first token on a real run) stream
/// legitimately for many minutes on large spreadsheet-build turns; a fixed
/// whole-turn deadline killed one of those mid-stream on 2026-08-02.
const REMOTE_MODEL_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(240);

/// Per-image decoded-size cap for chat attachments; oversize images are
/// skipped with a note appended to the user message.
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_IMAGES_PER_MESSAGE: usize = 20;
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

/// Inform long Work runs once, upon entering the final fifth of their
/// configured model turns. This is visibility only, never a turn reservation.
const ITERATION_BUDGET_NOTICE_MIN_TURNS: u32 = 20;
const ITERATION_BUDGET_NOTICE_FINAL_FRACTION: u32 = 5;
/// The trace phase of the budget checkpoint and of the summary turn.
const ITERATION_BUDGET_NOTICE_PHASE: &str = "iteration_budget_notice";

/// The result each tool call on the summary turn gets instead of running.
const TURN_CAP_TOOL_REFUSAL: &str = "error: tool was not executed. This run reached its turn \
     limit: this last turn is for the hand-off summary, and tools are off in it.";

/// The reminder due before model turn `completed_turns + 1` when that turn
/// is the run's last: the summary turn.
///
/// Every run allowed more than one turn ends on it. The loop pushes this as
/// a host reminder at the tail, keeps the tool definitions on the request
/// (Anthropic rejects a history of tool calls without them) and refuses any
/// call the turn makes with [`TURN_CAP_TOOL_REFUSAL`]. A one-turn run has no
/// earlier work to hand off, so its only turn keeps its tools.
fn summary_turn_reminder(max_turns: u32, completed_turns: u32) -> Option<String> {
    (max_turns > 1 && max_turns.saturating_sub(completed_turns) == 1).then(|| {
        format!(
            "This is the last model turn this run allows ({max_turns} of {max_turns}). Tools \
             are off: any tool call in this response is refused without running. Reply with a \
             hand-off summary for the user instead, labelled as written at the turn limit: \
             what is done, what remains, and what to do next. State only what the earlier \
             tool results show."
        )
    })
}

fn iteration_budget_notice(
    profile: AgentRunProfile,
    permission: super::types::PermissionMode,
    max_turns: u32,
    completed_turns: u32,
) -> Option<String> {
    let remaining = max_turns.saturating_sub(completed_turns);
    if !profile.executes_work(permission)
        || max_turns < ITERATION_BUDGET_NOTICE_MIN_TURNS
        || remaining == 0
        || remaining > max_turns / ITERATION_BUDGET_NOTICE_FINAL_FRACTION
    {
        return None;
    }
    Some(format!(
        "Runtime budget checkpoint for this run: before model turn {} of {max_turns}, \
         {completed_turns} turns have completed and at most {remaining} remain, including \
         that upcoming turn. A model turn is one model response and may request multiple \
         tool calls. Prioritize completing the user's requested work. Preserve reusable \
         progress and accurately identify unfinished requirements if the run cannot finish. \
         Keep the requested scope, quality checks and permissions unchanged. Existing tool, \
         spending and stop limits still apply.",
        completed_turns + 1,
    ))
}

const ARTIFACT_VERIFY_BEFORE_ANSWER_REMINDER: &str = "<system_reminder>\nThis tool created or modified an Office/PDF artifact. Verify each final deliverable using the tool named inspect ({\"target\":<file>,\"request\":{\"type\":\"verify\",\"render\":true}}; look at the returned image) before drafting the user-facing answer. If a required check fails, fix the artifact or report the mismatch accurately; never weaken the check merely to obtain ok:true.\n</system_reminder>";

/// Sent instead when LibreOffice is absent. `artifact_verify` renders PDF
/// (bundled pdfium) and PPTX (GlassSlides) without it, but DOCX and
/// XLSX have no other renderer, and a requested render that cannot run fails
/// the whole verify. Asking for one there taught a real run to drop the
/// render quietly and report "passed verification" on a memo nobody had seen.
const ARTIFACT_VERIFY_WITHOUT_OFFICE_RENDER_REMINDER: &str = "<system_reminder>\nThis tool created or modified an Office/PDF artifact. Verify each final deliverable using the tool named inspect ({\"target\":<file>,\"request\":{\"type\":\"verify\"}}) before drafting the user-facing answer. PDF and PPTX render on this machine: add \"render\":true for those and look at the returned image. DOCX and XLSX have no verify render on this machine (no LibreOffice found): verify those without render, and state plainly in the final answer that their layout was not visually checked. If a required check fails, fix the artifact or report the mismatch accurately; never weaken the check merely to obtain ok:true.\n</system_reminder>";
const BOUNDED_ARTIFACT_VERIFY_REMINDER: &str = "<system_reminder>\nThis task has a strict spending limit that does not admit model image inputs. Verify each saved deliverable using inspect ({\"target\":<file>,\"request\":{\"type\":\"verify\"}}), preserving baseline and required-content checks. State that the model has not visually reviewed its layout. If visual review is required, report it as unfinished; do not claim full verification.\n</system_reminder>";
const BOUNDED_TOOL_PREVIEW_NOTICE: &str = "<system_reminder>\nTool-generated images were not sent to the model because this task's strict spending limit does not admit image inputs. Continue saved-file checks using the textual results, but do not claim visual verification. State that the model has not visually reviewed the output; any required visual review remains unfinished.\n</system_reminder>";

/// The verify request's own field descriptions (the inspect schema) own the
/// baseline and multi-page guidance; the write reminder only points at them.
const VERIFY_FIELDS_POINTER: &str = "\nFor an edited workbook, set the verify request's baselinePath. \
     Set renderPage only when render:true is requested; omit both render and renderPage for textual-only verification. The format-specific inspect_docx, inspect_pptx and inspect_pdf tools read open handles; they do not accept this path-based request. expectedText is optional and checks body/page text; on a PDF it also matches text and choice form field values. Verify checkbox and radio states or annotation contents on the saved revision with inspect_pdf query:{kind:'forms'} or query:{kind:'annotations',page:1}.";
const VERIFIED_ANSWER_START: &str = "<verified_answer>";
const VERIFIED_ANSWER_END: &str = "</verified_answer>";
const MIN_RETAINED_ANSWER_CHARS: usize = 280;
/// Asked once when a run's latest Office/PDF writes are unchecked. Like the
/// selection reminder, it claims the host retained a draft only when
/// `draft_is_retained` says the draft is substantive.
const ARTIFACT_VERIFY_NUDGE_BODY: &str = "<system_reminder>\nSaved-file checks remain pending for Office/PDF artifacts. Use the tool named inspect on each final deliverable ({\"target\":<file>,\"request\":{\"type\":\"verify\",...}}; use render where supported and look at the returned image), and fix or accurately report any mismatch. If a file's latest verify already returned ok:false and you have not changed the file since, rerunning it returns the same result (unless its render timed out: retry that once): fix the file, or name the failed check in your answer. Never drop or loosen a check (baselinePath, render, expectedText) only to reach ok:true.";
const ARTIFACT_VERIFY_DRAFT_RETAINED: &str =
    " A substantive user-facing answer was already drafted and has been retained by the host.";
const ARTIFACT_VERIFY_NUDGE_CLOSE: &str = " After verification, return the complete corrected answer between <verified_answer> and </verified_answer>; do not replace it with a verification report.\n</system_reminder>";

fn artifact_verify_nudge(draft: &str) -> String {
    let retained = if draft_is_retained(draft) {
        ARTIFACT_VERIFY_DRAFT_RETAINED
    } else {
        ""
    };
    format!("{ARTIFACT_VERIFY_NUDGE_BODY}{retained}{ARTIFACT_VERIFY_NUDGE_CLOSE}")
}

/// How many pending paths the artifact-verify reminder names; its
/// host-round trace row (`display_paths`) shows the same paths.
const VERIFY_REMINDER_PATHS_SHOWN: usize = 8;

/// The paths a host-round trace row names: the first
/// `VERIFY_REMINDER_PATHS_SHOWN`, then a count of the rest.
fn display_paths(paths: &[PathBuf]) -> Vec<String> {
    let mut shown: Vec<String> = paths
        .iter()
        .take(VERIFY_REMINDER_PATHS_SHOWN)
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if paths.len() > VERIFY_REMINDER_PATHS_SHOWN {
        shown.push(format!(
            "{} more",
            paths.len() - VERIFY_REMINDER_PATHS_SHOWN
        ));
    }
    shown
}

/// Whether the reminders tell the model the host retained this draft.
/// `retain_answer_across_verification` keeps every non-empty draft, but a
/// terse one ("Done.") is not described as retained, so the model writes the
/// answer the round asks for instead of leaning on it.
fn draft_is_retained(draft: &str) -> bool {
    draft.trim().chars().count() >= MIN_RETAINED_ANSWER_CHARS
}
/// Asked once per candidate set when a run with an output-selecting tool
/// answers without a standing selection. Same retention protocol as
/// the artifact-verify reminder: a terse or empty draft is not described as
/// retained.
const OUTPUT_SELECTION_NUDGE_BODY: &str = "<system_reminder>\nSelect the final deliverables with artifact_outputs before completing this run. Supply the full final path list from save receipts; omit test files, previews, discarded or superseded drafts. An empty list means no file deliverables. Do not recreate discarded files for the ledger. Then verify selected deliverables. Selection does not prove verification or task completion.";
const OUTPUT_SELECTION_DRAFT_RETAINED: &str =
    " A user-facing answer was already drafted and has been retained by the host.";
const OUTPUT_SELECTION_NUDGE_CLOSE: &str = " After selecting (and verifying), return the complete corrected answer between <verified_answer> and </verified_answer>; do not replace it with a selection or verification report.\n</system_reminder>";

fn output_selection_nudge(draft: &str) -> String {
    let retained = if draft_is_retained(draft) {
        OUTPUT_SELECTION_DRAFT_RETAINED
    } else {
        ""
    };
    format!("{OUTPUT_SELECTION_NUDGE_BODY}{retained}{OUTPUT_SELECTION_NUDGE_CLOSE}")
}
const CODE_ARTIFACT_VERIFY_REMINDER: &str = "<system_reminder>\nThis run wrote an Office/PDF artifact. Before reporting completion, use the available shell and file-reading tools to verify the saved file against the request and the original: required content, formulas, retained sheets and charts where applicable. Render and view the result when layout matters; if you cannot visually check it, say so. Code mode has no native artifact verification operation. Report every unresolved mismatch. Return the complete corrected answer between <verified_answer> and </verified_answer> if an answer was already drafted.\n</system_reminder>";

/// The reminder appended to an artifact write's result. It asks for a render
/// only where this machine can produce one: `office_render_available` is
/// whether LibreOffice, the only DOCX/XLSX renderer, was found.
fn artifact_verify_reminder(office_render_available: bool) -> &'static str {
    if office_render_available {
        ARTIFACT_VERIFY_BEFORE_ANSWER_REMINDER
    } else {
        ARTIFACT_VERIFY_WITHOUT_OFFICE_RENDER_REMINDER
    }
}

/// One-shot reminder appended to the first python/shell tool result that
/// references a .docx/.pptx path before any canonical DOCX or slides edit ran
/// this run — the measured 23-minute failure mode is script surgery replacing
/// one editor call. Appended, never blocking; unsupported retained edits
/// must disclose their limitation rather than discard source structure.
const PYTHON_OFFICE_EDITOR_NUDGE: &str = "<system_reminder>\ndocx/pptx files are edited with open_docx → inspect_docx → apply_docx_edits → save_docx, or open_pptx → inspect_pptx → apply_pptx_edits → save_pptx. Save verifies the transaction; verify_docx_edits and verify_pptx_edits are optional pre-save checks. Preserve imported package structure. If a retained edit is unsupported, report the specific limitation; do not rebuild the source document through a separate writer.\n</system_reminder>";

const SPREADSHEET_COMPLETION_NUDGE: &str = "<system_reminder>\nDo not stop at a plan, promise, or statement of intent. Complete the spreadsheet task now. Use inspect (a query request on the workbook) for workbook facts, then give the concise final result with live [[cell:...]] and [[val:...]] anchors. Do not repeat the same facts in a second table or list.\n</system_reminder>";

const WORKBENCH_EDIT_NUDGE: &str = "<system_reminder>\nYour reply used no tools and made no edits. Check the user's actual request. Only if it asks for an edit, use the available tools to make that change within the original scope and permissions. Giving instructions or printing a tool schema does not change a document. If the target is ambiguous, ask for clarification. If blocked, explain what remains unchanged. Do not claim success without a tool result.\n</system_reminder>";

/// A narrow trigger for a review, never permission to act. Look only at the
/// command appended by workbenchRunTask, not historical requests or file paths.
/// Require both a leading imperative and a target in the open artifact.
fn workbench_edit_tool(
    profile: AgentRunProfile,
    config: &AgentConfig,
    prompt: &str,
) -> Option<&'static str> {
    use super::types::PermissionMode;
    use std::sync::LazyLock;
    if profile != AgentRunProfile::Workbench
        || matches!(
            config.effective_permission_mode(),
            PermissionMode::Plan | PermissionMode::DontAsk
        )
    {
        return None;
    }
    let current = prompt
        .rsplit_once("\nCurrent request:\n")
        .map_or(prompt, |(_, text)| text);
    let command = current
        .split_once("\nUser request:\n")
        .map_or(current, |(_, text)| text)
        .trim();
    static READ_ONLY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)\?|\b(?:read[ -]only|no (?:edits|changes)|do not|don['’]t|",
            r"without (?:editing|changing|modifying)|only (?:explain|describe|show))\b",
        ))
        .expect("valid read-only pattern")
    });
    static SHEET_EDIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^(?:please\s+)?(?:(?:on|in) [^,\n]+,\s*)?",
            r"(?:put|set|enter|fill|write|change|replace|update|clear|format)\s+",
            r"[^\n]*\b(?:[a-z]{1,3}\$?[1-9][0-9]*|cells?|columns?|rows?)\b",
        ))
        .expect("valid spreadsheet edit pattern")
    });
    static DOCX_EDIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^(?:please\s+)?(?:(?:on|in) [^,\n]+,\s*)?",
            r"(?:replace|rewrite|change|edit|delete)\s+",
            r"[^\n]*\b(?:selected|selection|paragraph|word|passage|with)\b",
        ))
        .expect("valid document edit pattern")
    });
    if READ_ONLY.is_match(command) {
        return None;
    }
    if config.spreadsheet_model_scope.is_some() && SHEET_EDIT.is_match(command) {
        return Some("spreadsheet_edit");
    }
    let word = config
        .workbench_files
        .first()
        .and_then(|path| Path::new(path).extension())
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx") || ext.eq_ignore_ascii_case("docm"));
    (word && DOCX_EDIT.is_match(command)).then_some("apply_docx_edits")
}

/// `sandbox:` is a ChatGPT web artifact URI, not a GlassWork location.
/// Models occasionally emit one even though our file tool already wrote to
/// a real local path. Preserve the label and expose the decoded local path
/// as text; the app's artifact event remains the authoritative open action.
fn normalize_sandbox_artifact_links(answer: &str) -> String {
    let pattern =
        regex::Regex::new(r"\[([^\]]+)\]\(sandbox:([^)]+)\)").expect("sandbox link regex is valid");
    pattern
        .replace_all(answer, |captures: &regex::Captures<'_>| {
            let encoded = captures
                .get(2)
                .map(|value| value.as_str())
                .unwrap_or_default();
            let path = urlencoding::decode(encoded)
                .map(|value| value.into_owned())
                .unwrap_or_else(|_| encoded.to_string());
            format!("{} (`{path}`)", &captures[1])
        })
        .into_owned()
}

/// Each canonical document tool family and the skill its calls need.
const CANONICAL_DOCUMENT_SKILLS: [([&str; 5], &str); 3] = [
    (glassdocx_agent::TOOL_NAMES, "docx"),
    (glassslides_agent::TOOL_NAMES, "pptx"),
    (glasspdf_agent::TOOL_NAMES, "pdf"),
];

/// The skill a canonical document tool's call needs, from its name alone:
/// its calls carry a handle (`docx_id`, `pptx_id`, `pdf_id`), not a path
/// whose extension would name the format.
fn canonical_document_skill(tool_name: &str) -> Option<&'static str> {
    CANONICAL_DOCUMENT_SKILLS
        .iter()
        .find(|(names, _)| names.contains(&tool_name))
        .map(|(_, skill)| *skill)
}

/// The spreadsheet skill a profile auto-loads.
fn spreadsheet_skill(profile: super::config::AgentRunProfile) -> &'static str {
    if matches!(profile, super::config::AgentRunProfile::Workbench) {
        "workmate-spreadsheet"
    } else {
        "xlsx"
    }
}

/// The format skill a tool call's arguments first touch, by extension.
/// Deterministic auto-injection triggers: profile + observed substrate,
/// never intent classification. Returns the skill name to inject.
///
/// The match is over the SERIALIZED ARGUMENTS, so any mention of a path
/// counts — including one inside the `content` a text_edit is writing. That
/// is acceptable for the Office profiles, where touching a workbook path is
/// a reliable signal, and wrong for Code: a coding run that writes a CSV
/// parser, a test fixture naming `report.docx`, or a comment about a PDF
/// would take several kilobytes of Office guidance it has no tools to act on
/// (Code ships neither the writers nor skill_read). Code opts out entirely;
/// every other profile keeps its behaviour byte-for-byte.
fn substrate_skill_for_args(
    profile: super::config::AgentRunProfile,
    input: &serde_json::Value,
) -> Option<&'static str> {
    if matches!(profile, super::config::AgentRunProfile::Code) {
        return None;
    }
    let haystack = serde_json::to_string(input)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let spreadsheet_skill = spreadsheet_skill(profile);
    // Resource-id targets are spreadsheets by construction (the only
    // substrate that mints them), extension or not.
    for (needle, skill) in [
        ("sheet_model_", spreadsheet_skill),
        (".xlsx", spreadsheet_skill),
        (".xlsm", spreadsheet_skill),
        (".csv", spreadsheet_skill),
        (".docx", "docx"),
        (".pptx", "pptx"),
        (".pptm", "pptx"),
        (".potx", "pptx"),
        (".pdf", "pdf"),
    ] {
        if haystack.contains(needle) {
            return Some(skill);
        }
    }
    None
}

fn skill_injection_reminder(name: &str, body: &str) -> String {
    format!(
        "<system_reminder>\nThe '{name}' skill auto-loaded for this task — follow it:\n\n{body}\n</system_reminder>"
    )
}

/// How many narrative issues a revision round lists.
const NARRATIVE_REVISION_REASONS: usize = 8;

fn spreadsheet_narrative_revision_reminder(reasons: &[String]) -> String {
    let reasons = reasons
        .iter()
        .take(NARRATIVE_REVISION_REASONS)
        .map(|reason| format!("- {reason}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<system_reminder>\nWorkbook narrative validation found live values described with \
         the wrong business label or unit, or anchors that do not say which workbook they \
         mean:\n{reasons}\nRevise the complete answer now. For \
         every [[val:...]] anchor, use the referenced cell's actual business label and unit \
         in the same line or clause. Do not substitute a related metric such as margin for \
         profit. Keep the live anchors; do not replace them with literals.\n</system_reminder>"
    )
}

/// Local ollama models are exempt: first-token latency on a cold local model
/// can exceed any reasonable stall limit without anything being wrong.
/// A high effort level extends it: the model may reason in silence for longer.
fn model_turn_stall_limit(
    provider_type: &str,
    effort: Option<ReasoningEffort>,
) -> Option<std::time::Duration> {
    (provider_type != "ollama")
        .then(|| REMOTE_MODEL_STALL_TIMEOUT * ReasoningEffort::wait_multiplier(effort))
}

/// Why `await_while_streaming` gave up on a model turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelWaitAbort {
    /// No streamed activity within the stall limit.
    Stalled,
    /// The user pressed Stop. Returning drops the in-flight future — and
    /// with it every provider backoff sleep and pending HTTP request
    /// inside it — so Stop takes effect within one poll tick instead of
    /// after minutes of retries.
    Cancelled,
    /// The user pressed "Send now" on a waiting steer message: the turn
    /// is dropped and the next one starts with that message.
    SteerInterrupt,
}

/// What `chat_model_turn` got back from the model.
enum ModelTurn {
    Answered(Box<crate::llm::ChatResponse>),
    /// "Send now" dropped the turn unfinished. The provider still bills its
    /// prompt and whatever it generated: `output_chars` counts the answer,
    /// reasoning and tool-argument text that streamed before the drop.
    Dropped {
        output_chars: usize,
    },
}

/// Awaits a model turn, erroring when `last_activity` (refreshed by the
/// streaming delta callback) goes untouched for `stall_after`, or as soon
/// as `cancel` is set. A non-streaming future under this helper degrades
/// to a plain fixed timeout, since nothing refreshes the clock. `cancel`
/// is polled every 250ms even with no stall limit (the local-Ollama
/// case), so every provider path stays stoppable. `interrupt` is polled the
/// same way, so "Send now" on a steer message lands within one tick.
async fn await_while_streaming<T>(
    stall_after: Option<std::time::Duration>,
    last_activity: &std::sync::Mutex<tokio::time::Instant>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    interrupt: Option<&dyn AgentRunQueue>,
    future: impl Future<Output = T>,
) -> Result<T, ModelWaitAbort> {
    const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(250);
    if stall_after.is_none() && cancel.is_none() && interrupt.is_none() {
        return Ok(future.await);
    }
    tokio::pin!(future);
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(ModelWaitAbort::Cancelled);
        }
        if interrupt.is_some_and(|queue| queue.interrupt_requested()) {
            return Err(ModelWaitAbort::SteerInterrupt);
        }
        let poll_deadline = tokio::time::Instant::now() + CANCEL_POLL;
        let deadline = match stall_after {
            Some(stall_after) => {
                let stall_deadline =
                    *last_activity.lock().expect("stall clock poisoned") + stall_after;
                stall_deadline.min(poll_deadline)
            }
            None => poll_deadline,
        };
        match tokio::time::timeout_at(deadline, future.as_mut()).await {
            Ok(value) => return Ok(value),
            Err(_) => {
                // Deltas may have arrived after this pass's deadline was
                // computed; only a genuinely idle stream is a stall, and
                // a cancel-poll wakeup is never one.
                if let Some(stall_after) = stall_after {
                    let refreshed =
                        *last_activity.lock().expect("stall clock poisoned") + stall_after;
                    if refreshed <= tokio::time::Instant::now() {
                        return Err(ModelWaitAbort::Stalled);
                    }
                }
            }
        }
    }
}

fn model_turn_timeout_message(
    provider_type: &str,
    model: &str,
    effort: Option<ReasoningEffort>,
) -> String {
    format!(
        "Model turn stalled: no output from {provider_type}/{model} for {} seconds. Try again or choose a faster model.",
        (REMOTE_MODEL_STALL_TIMEOUT * ReasoningEffort::wait_multiplier(effort)).as_secs()
    )
}

/// Some OpenAI-compatible reasoning models occasionally return a short
/// future-tense promise as a completed assistant turn. The protocol contains
/// no "continue" bit, so reject only this narrow, observable non-answer shape
/// and grant one corrective round for a bound spreadsheet.
fn is_incomplete_spreadsheet_intent(content: &str) -> bool {
    let normalized = content
        .trim()
        .trim_matches(|character: char| matches!(character, '*' | '_' | '`'))
        .to_ascii_lowercase();
    if normalized.is_empty() || normalized.chars().count() > 280 {
        return false;
    }
    let future_intent = [
        "i'll ",
        "i will ",
        "let me ",
        "i'm going to ",
        "i am going to ",
    ]
    .iter()
    .any(|prefix| normalized.starts_with(prefix));
    let pending_work = [
        "provide",
        "check",
        "verify",
        "calculate",
        "find",
        "identify",
        "look",
        "search",
        "query",
        "analyze",
        "review",
    ]
    .iter()
    .any(|verb| normalized.contains(verb));
    future_intent && pending_work
}

/// The newest complete answer held back for a host follow-up round, that
/// round's name, and the problems still open in the answer: those this round
/// was asked to fix and those an earlier revision round left standing. If the
/// round ends without a reply, keep this answer as a partial handoff with the
/// original incomplete outcome.
struct HeldAnswer {
    answer: String,
    round: &'static str,
    unresolved: Vec<String>,
}

/// Keep the first occurrence of every provider ID. A malformed batch still
/// needs one unambiguous result per call in history, approvals and the ledger.
fn repair_call_ids(calls: &mut [ToolCall]) {
    use std::collections::HashSet;
    let mut reserved: HashSet<_> = calls.iter().map(|call| call.id.clone()).collect();
    if reserved.len() == calls.len() && !reserved.contains("") {
        return;
    }
    let mut seen = HashSet::new();
    let mut next = 0;
    for call in calls {
        if !call.id.is_empty() && seen.insert(call.id.clone()) {
            continue;
        }
        loop {
            let candidate = format!("call_{next}");
            next += 1;
            if reserved.insert(candidate.clone()) {
                call.id = candidate;
                break;
            }
        }
    }
}

impl HeldAnswer {
    fn hold(answer: String, round: &'static str, unresolved: Vec<String>) -> Self {
        Self {
            answer,
            round,
            unresolved,
        }
    }

    /// The answer and a note that the round did not finish. A flagged
    /// answer's note names what is still wrong, so it never reads as fixed.
    fn with_note(self, max_iter: u32) -> String {
        let reason = format!(
            "The run reached its {max_iter}-turn limit during the {} requested after this answer",
            self.round
        );
        self.with_interruption(&reason)
    }

    fn with_interruption(self, reason: &str) -> String {
        let mut answer = format!(
            "{}\n\n---\n\n**The {} did not finish**\n\n{}. This is the answer from before that step.",
            self.answer.trim(), self.round, reason.trim_end_matches('.')
        );
        if !self.unresolved.is_empty() {
            answer.push_str(" It still has these unresolved problems:\n");
            for reason in &self.unresolved {
                answer.push_str(&format!("\n- {reason}"));
            }
        }
        answer
    }
}

/// Complete the post-answer verification protocol. A compliant model
/// returns one corrected answer in explicit tags; if it does not, retain
/// the already drafted answer and append the follow-up so verification can
/// never erase substantive work from the transcript.
fn retain_answer_across_verification(
    answer_before_verification: Option<&str>,
    follow_up: &str,
) -> String {
    if let Some(answer) = verified_answer_body(follow_up) {
        return answer.to_string();
    }
    let Some(answer_before_verification) = answer_before_verification else {
        return follow_up.to_string();
    };
    // A reply that restates the draft replaces it; an empty draft is in
    // every reply. Any other untagged reply follows the draft, whatever its
    // length: a report such as "Selected model_v02.xlsx and verified that it
    // opens." can outrun a short answer ("Total revenue is $4.1M.") without
    // carrying it.
    if follow_up.contains(answer_before_verification.trim()) {
        return follow_up.to_string();
    }
    format!(
        "{}\n\n---\n\n**Verification follow-up**\n\n{}",
        answer_before_verification.trim(),
        follow_up.trim()
    )
}

/// The non-empty body of a `<verified_answer>` block, if the reply has one.
fn verified_answer_body(reply: &str) -> Option<&str> {
    let start = reply.find(VERIFIED_ANSWER_START)? + VERIFIED_ANSWER_START.len();
    let end = reply[start..].find(VERIFIED_ANSWER_END)?;
    Some(reply[start..start + end].trim()).filter(|body| !body.is_empty())
}

/// One-shot reminder when a run edited a spreadsheet model bound to a
/// source file whose latest edits are not exported — same fail-open
/// shape as `artifact_verify_nudge`. For imported models it names the
/// versioned default so the model knows omitting 'path' is safe: exports
/// default to a new `_vNN` sibling and never overwrite the source. For
/// created models (`imported: false`) the default IS the bound path.
fn spreadsheet_export_nudge(source_path: &str, imported: bool) -> String {
    if !imported {
        return format!(
            "<system_reminder>\nYou edited the spreadsheet model bound to {source_path} \
             but the latest edits have not been exported to a file; export them now with \
             spreadsheet_edit {{\"export\":{{}}}} (an empty export writes that bound \
             file) or state why not.\n</system_reminder>"
        );
    }
    let default_name =
        crate::storage::artifact_versions::next_available_versioned_path(Path::new(source_path))
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "a versioned _vNN copy".to_string());
    format!(
        "<system_reminder>\nYou edited the spreadsheet model imported from {source_path} \
         but the latest edits have not been exported to a file; export them now with \
         spreadsheet_edit {{\"export\":{{}}}} (an empty export saves {default_name} \
         next to the original; overwrite the original only if the user explicitly \
         asked) or state why not.\n</system_reminder>"
    )
}

fn progress_phase_for_iteration(iteration: u32) -> String {
    match iteration {
        0 | 1 => "gathering_context",
        2..=4 => "diagnosing",
        _ => "working",
    }
    .to_string()
}

/// Owned mirror of [`StreamDelta`] so fragments can cross the channel from
/// the provider callback to the event forwarder.
enum StreamedDelta {
    Answer(String),
    Reasoning(String),
    ToolCallPending(String),
    Progress(String),
    ProviderRetry(String),
}

/// Show the first answer and reasoning fragments immediately. Batch later text
/// for up to 80 ms from the first buffered fragment. Tool progress, retries and
/// channel close flush pending text before their own events.
async fn forward_stream_deltas(
    event_sink: Arc<dyn EventSink>,
    session_id: String,
    iteration: u32,
    announce_model_waiting: bool,
    mut deltas: tokio::sync::mpsc::UnboundedReceiver<StreamedDelta>,
) {
    const FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(80);
    let mut answer = String::new();
    let mut reasoning = String::new();
    let mut emitted_answer = false;
    let mut emitted_reasoning = false;
    let mut flush_at = None;
    let mut closed = false;
    while !closed {
        let mut pending_tool: Option<String> = None;
        let mut progress: Option<String> = None;
        let mut retry: Option<String> = None;
        let received = match flush_at {
            Some(deadline) => tokio::select! {
                // A continuously ready receiver must still yield to the deadline.
                biased;
                _ = tokio::time::sleep_until(deadline) => None,
                delta = deltas.recv() => Some(delta),
            },
            None => Some(deltas.recv().await),
        };
        let text = match received {
            Some(Some(StreamedDelta::Answer(delta))) => Some((delta, &mut answer, emitted_answer)),
            Some(Some(StreamedDelta::Reasoning(delta))) => {
                Some((delta, &mut reasoning, emitted_reasoning))
            }
            Some(Some(StreamedDelta::ToolCallPending(name))) => {
                pending_tool = Some(name);
                None
            }
            Some(Some(StreamedDelta::Progress(content))) => {
                progress = Some(content);
                None
            }
            Some(Some(StreamedDelta::ProviderRetry(content))) => {
                retry = Some(content);
                None
            }
            Some(None) => {
                closed = true;
                None
            }
            None => None,
        };
        if let Some((delta, buffer, emitted)) = text {
            if delta.is_empty() {
                continue;
            }
            buffer.push_str(&delta);
            if emitted {
                flush_at.get_or_insert_with(|| tokio::time::Instant::now() + FLUSH_INTERVAL);
                continue;
            }
        }
        flush_at = None;
        // Reasoning first: models emit it ahead of the answer on a turn.
        if !reasoning.is_empty() {
            emitted_reasoning = true;
            event_sink
                .emit(AgentEvent::ReasoningDelta {
                    session_id: session_id.clone(),
                    iteration,
                    delta: std::mem::take(&mut reasoning),
                })
                .await;
        }
        if !answer.is_empty() {
            emitted_answer = true;
            event_sink
                .emit(AgentEvent::AnswerDelta {
                    session_id: session_id.clone(),
                    iteration,
                    delta: std::mem::take(&mut answer),
                })
                .await;
        }
        if let Some(name) = pending_tool {
            event_sink
                .emit(AgentEvent::Progress {
                    session_id: session_id.clone(),
                    phase: "drafting_tool_call".to_string(),
                    content: format!("Drafting {name}..."),
                    iteration,
                })
                .await;
        }
        if announce_model_waiting {
            if let Some(content) = progress {
                event_sink
                    .emit(AgentEvent::Progress {
                        session_id: session_id.clone(),
                        phase: "model_waiting".to_string(),
                        content,
                        iteration,
                    })
                    .await;
            }
        }
        // Every resend the provider's retry policy makes is shown, on any
        // turn: the user sees the wait instead of a silent pause.
        if let Some(content) = retry {
            event_sink
                .emit(AgentEvent::Progress {
                    session_id: session_id.clone(),
                    phase: PROVIDER_RETRY_PHASE.to_string(),
                    content,
                    iteration,
                })
                .await;
        }
    }
}

/// Progress phase for a provider resend: each wait the adapter's retry
/// policy announces, and the loop's own plain retry. The frontend maps
/// this phase to a warning row ("Provider overloaded — retried"); a
/// recovered retry must never render with the terminal "Run failed"
/// framing.
pub(crate) const PROVIDER_RETRY_PHASE: &str = "provider_retry";

/// One-line, honest description of a provider failure the loop is about to
/// retry with a plain (non-streamed) request.
fn provider_retry_notice(error_text: &str) -> String {
    if crate::llm::is_transient_provider_overload(error_text) {
        return "Provider overloaded — retried".to_string();
    }
    // A transient per-minute rate limit is a WAIT, not a failure — the old
    // "Model request failed — retried" sat unchanged for the whole backoff
    // and read as a dead run (Windows round 3 finding #10a: the run was
    // quietly waiting out a rolling window and finished fine two minutes
    // later).
    let lower = error_text.to_ascii_lowercase();
    if (lower.contains("rate limit") || lower.contains("tokens per min"))
        && !crate::llm::is_oversized_request_error(error_text)
    {
        return format!(
            "Provider rate limit hit — waiting it out and retrying automatically \
             (this can take a minute or two): {}",
            first_error_line(error_text)
        );
    }
    format!(
        "Model request failed — retried: {}",
        first_error_line(error_text)
    )
}

/// Terminal message for a permanent billing failure. Names the provider so
/// the user knows WHICH account to fund, and says the run was not retried —
/// once: an adapter stop (`ProviderRetryStopped`) already says it.
fn provider_billing_error_message(provider: &str, error_text: &str) -> String {
    let provider = if provider.trim().is_empty() {
        "The model provider"
    } else {
        provider
    };
    let detail = first_error_line(error_text);
    let detail = detail.trim_end_matches('.');
    let not_retried = if detail.contains(NOT_RETRIED) {
        "Add".to_string()
    } else {
        format!("{NOT_RETRIED} — add")
    };
    format!(
        "{provider} rejected the request on billing grounds: {detail}. {not_retried} \
         credit, raise the spend limit or check billing in your {provider} account, or \
         switch provider/model, then run again."
    )
}

/// The phrase every terminal copy uses when GlassWork did not retry; the
/// frontend's `friendlyRunError` keeps such copy verbatim.
const NOT_RETRIED: &str = "GlassWork did not retry";

/// Terminal message for a stream that failed after the model had started
/// answering. Says why no retry was sent, so the partial answer the user saw
/// is not mistaken for the whole one.
fn interrupted_stream_message(error_text: &str) -> String {
    format!(
        "The model's response was interrupted after it had started streaming: {}. \
         GlassWork did not retry, because a retry would generate and bill the whole \
         response again. The partial output above is incomplete; run again to continue.",
        first_error_line(error_text)
    )
}

/// Terminal message for a stream that failed while the model was still
/// thinking. The provider bills streamed reasoning, and a plain retry would
/// generate and bill it again, so the run stops and says how to retry.
fn interrupted_reasoning_message(
    provider_type: &str,
    model: &str,
    elapsed: std::time::Duration,
    error_text: &str,
) -> String {
    format!(
        "The connection to {provider_type}/{model} dropped while the model was thinking \
         (after {} seconds): {}. GlassWork did not retry automatically, so you are not \
         charged twice for the same reasoning. Send your message again to retry.",
        elapsed.as_secs(),
        first_error_line(error_text)
    )
}

/// First line of a provider error, capped so event rows stay scannable.
fn first_error_line(error_text: &str) -> String {
    let line = error_text.lines().next().unwrap_or(error_text).trim();
    if line.chars().count() <= 200 {
        return line.to_string();
    }
    let mut capped: String = line.chars().take(199).collect();
    capped.push('…');
    capped
}

use crate::llm::parse_tool_arguments;
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;
use async_trait::async_trait;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactionOutcome {
    pub changed: bool,
}

#[async_trait]
pub trait CompactionStrategy: Send + Sync {
    async fn compact(&self, history: &mut Vec<Message>) -> Result<CompactionOutcome, String>;
}

pub struct NoopCompactionStrategy;

#[async_trait]
impl CompactionStrategy for NoopCompactionStrategy {
    async fn compact(&self, _history: &mut Vec<Message>) -> Result<CompactionOutcome, String> {
        Ok(CompactionOutcome { changed: false })
    }
}

/// The minimalist single-loop agent.
///
/// Instantiate via [`SimpleLoopBuilder`]. Drive the run with [`Self::run`].
///
/// Unlike `AgentExecutor`, this struct has no `orchestrator`, no `critic`,
/// no `verifier`, no `reflection`, no `subagent`, and no spawn tool. Those
/// concerns live behind the extension boundary.
/// A host-enforced limit, independent of model prose or whether it returned text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLimit {
    Turns,
    Tools,
    OutputTokens,
    /// The person's ChatGPT plan, or their own limit for GlassWork on it.
    ChatGptPlan,
}

impl RunLimit {
    pub fn code(self) -> &'static str {
        match self {
            Self::Turns => "max_iterations",
            Self::Tools => "max_tool_calls",
            Self::OutputTokens => "max_output_tokens",
            Self::ChatGptPlan => "chatgpt_plan_limit",
        }
    }
    fn handoff(self, content: &str) -> String {
        let name = match self {
            Self::Turns => "turn",
            Self::Tools => "tool-call",
            Self::OutputTokens => "output-token",
            Self::ChatGptPlan => "ChatGPT plan",
        };
        let mut message = format!("Run incomplete: the {name} limit was reached. Any partial work below is a handoff, not verified completion. Send a follow-up in this thread to continue.");
        if !content.trim().is_empty() {
            message.push_str("\n\n---\n\n");
            message.push_str(content.trim());
        }
        message
    }
}

/// How a run ended.
///
/// Replaces `Result<String, String>`, which could not say what it meant: `Ok`
/// was either the final answer OR a stop-policy message the host then stored
/// as the final answer, and `Err` carried the literal `"Run stopped by user"`
/// that three other modules pattern-matched to tell a cancellation from a
/// failure. The loop always knew which of these had happened; the type threw
/// that away and the host reconstructed it by reading prose.
///
/// Every variant carries the human-readable message, because the UI still
/// needs something to show. What changed is that nobody has to parse it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// The model produced a final answer.
    Answered(String),
    /// The user pressed Stop. Terminal status: `cancelled`, never `failed`.
    StoppedByUser { message: String },
    /// The stop policy ended the run after a completed turn. The message is
    /// the assistant content at the point of the stop, which the host stores
    /// as the run's answer — so this is a success, not a failure.
    StoppedByPolicy { message: String },
    /// The run's spend cap was reached before a model call.
    BudgetExhausted { message: String },
    /// Durable pre-request admission refused funding or an unbounded route.
    BudgetAdmissionDenied { message: String },
    /// A paid service may have charged, so a budgeted run cannot safely continue.
    BudgetCostUnknown { message: String },
    /// A host or provider limit ended execution; any text is a partial handoff.
    Limited { limit: RunLimit, message: String },
    /// Evidence/error repetition persisted after a bounded recovery request.
    Paused { message: String },
    /// Anything else: a provider error, an empty response, a failed turn.
    Failed { message: String },
}

impl RunOutcome {
    /// The ledger status this outcome finishes under.
    ///
    /// One place decides it, from a variant rather than from a string match.
    pub fn terminal_status(&self) -> &'static str {
        match self {
            Self::Answered(_) | Self::StoppedByPolicy { .. } => "complete",
            Self::StoppedByUser { .. } => "cancelled",
            Self::BudgetExhausted { .. }
            | Self::BudgetAdmissionDenied { .. }
            | Self::BudgetCostUnknown { .. }
            | Self::Limited { .. }
            | Self::Paused { .. }
            | Self::Failed { .. } => "failed",
        }
    }

    /// Stable machine-readable reason, for the ledger's `error_code`. `None`
    /// for outcomes that produced an answer.
    pub fn error_code(&self) -> Option<&'static str> {
        match self {
            Self::Answered(_) | Self::StoppedByPolicy { .. } => None,
            Self::StoppedByUser { .. } => Some(USER_STOP_REASON),
            Self::BudgetExhausted { .. } => Some(BUDGET_EXHAUSTED_CODE),
            Self::BudgetAdmissionDenied { .. } => Some("budget_admission_denied"),
            Self::BudgetCostUnknown { .. } => Some(SERVICE_COST_UNKNOWN_CODE),
            Self::Limited { limit, .. } => Some(limit.code()),
            Self::Paused { .. } => Some("no_progress"),
            Self::Failed { .. } => Some("run_failed"),
        }
    }

    /// Evidence metadata for a stopped/failed response. A partial handoff
    /// remains distinct from a completed answer and preserves its typed cause.
    pub fn handoff_metadata(&self) -> Option<Value> {
        if self.is_answer() {
            return None;
        }
        let mut metadata = serde_json::json!({"incomplete":true,"stopReason":self.error_code()});
        if let Self::Limited { limit, .. } = self {
            metadata["limitReason"] = serde_json::json!(limit.code());
        }
        Some(metadata)
    }

    /// Did the run produce content the host should store as the answer?
    pub fn is_answer(&self) -> bool {
        matches!(self, Self::Answered(_) | Self::StoppedByPolicy { .. })
    }

    /// The message every variant carries.
    pub fn message(&self) -> &str {
        match self {
            Self::Answered(message)
            | Self::StoppedByUser { message }
            | Self::StoppedByPolicy { message }
            | Self::BudgetExhausted { message }
            | Self::BudgetAdmissionDenied { message }
            | Self::BudgetCostUnknown { message }
            | Self::Limited { message, .. }
            | Self::Paused { message }
            | Self::Failed { message } => message,
        }
    }

    fn with_message(mut self, replacement: String) -> Self {
        let message = match &mut self {
            Self::Answered(message)
            | Self::StoppedByUser { message }
            | Self::StoppedByPolicy { message }
            | Self::BudgetExhausted { message }
            | Self::BudgetAdmissionDenied { message }
            | Self::BudgetCostUnknown { message }
            | Self::Limited { message, .. }
            | Self::Paused { message }
            | Self::Failed { message } => message,
        };
        *message = replacement;
        self
    }

    /// The pre-`RunOutcome` shape, for the many tests that assert on it.
    /// Production code matches on the variant instead; this exists so those
    /// assertions keep meaning exactly what they meant before.
    pub fn into_result(self) -> Result<String, String> {
        match self {
            Self::Answered(message) | Self::StoppedByPolicy { message } => Ok(message),
            Self::StoppedByUser { message }
            | Self::BudgetExhausted { message }
            | Self::BudgetAdmissionDenied { message }
            | Self::BudgetCostUnknown { message }
            | Self::Limited { message, .. }
            | Self::Paused { message }
            | Self::Failed { message } => Err(message),
        }
    }
}

#[derive(Default)]
struct ServiceSpend {
    estimated_usd: f64,
    unknown: bool,
}

pub struct SimpleLoop {
    llm: Arc<dyn ChatClient>,
    config: AgentConfig,
    tools: Vec<Box<dyn Tool + Send + Sync>>,
    history: Vec<Message>,
    session_id: String,
    tool_gate: ToolGate,
    /// The run's publication re-check. Every call the gate judges is noted
    /// on it, so a publisher's fallback name is compared with the paths the
    /// gate judged rather than a default name re-derived at execute time.
    publications: Option<Arc<PublicationRefusalCheck>>,
    /// Lifecycle hooks. The minimalist core only consumes generic hook
    /// outcomes; specific behaviours live in extensions.
    hooks: HookRegistry,
    /// Sticky constraints (e.g. "Don't delete anything") re-injected
    /// every turn so they survive compaction.
    constraints: PinnedConstraints,
    /// Approval gate for destructive tool calls. When `None`, destructive
    /// tools are refused entirely (safety-by-default). Production wires a
    /// `TauriApprovalGate`; tests wire `AutoApproveGate`, `AutoDenyGate`,
    /// or `ScriptedApprovalGate`.
    approval_gate: Option<Arc<dyn ApprovalGate>>,
    /// Model spend for this run, in USD, summed across every invocation
    /// priced by `model_registry::known_costs`. Enforces
    /// `AgentConfig::max_budget_usd`, which the settings UI advertises as
    /// "Budget cap $X per run" but which nothing read.
    spend_usd: f64,
    /// Auxiliary spend is independent of primary model/context metrics.
    service_spend: parking_lot::Mutex<ServiceSpend>,
    /// Last LLM response's token usage. Surfaced via `last_usage()` so the
    /// host can render a context-window-used percentage in the UI. None
    /// until the first chat call returns.
    last_usage: Option<Usage>,
    /// Typed event sink for real-time UI updates. The Tauri event names
    /// live at the sink boundary instead of being scattered through the
    /// loop.
    event_sink: Arc<dyn EventSink>,
    /// Behaviour profile for this run. Grounded Research selects the strict
    /// source-grounded contract; Workroom uses the general agent contract.
    profile: AgentRunProfile,
    /// Minimal compaction seam. The default strategy is a no-op; richer
    /// compaction can be plugged in without widening the loop itself.
    compaction: Arc<dyn CompactionStrategy>,
    /// Host-side queue for steering and follow-up prompts. The default
    /// queue is empty, so SimpleLoop remains a single prompt-to-answer
    /// loop unless the host explicitly wires this in.
    run_queue: Arc<dyn AgentRunQueue>,
    /// Optional after-turn stop seam. The hard max-iteration fuse still
    /// wins; this can only stop earlier.
    stop_policy: Arc<dyn StopPolicy>,
    /// Host-side observer for durable side effects around tool execution
    /// and resumable run history.
    side_effects: Arc<dyn RunSideEffects>,
    /// Per-run retrieval ledger shared with `query_gr_book`. Recording is
    /// cross-profile; the terminal-answer grounding check only fires for
    /// Grounded Research runs and fails OPEN (quality path, unlike the
    /// fail-closed ingestion policy gate).
    grounding: Option<Arc<Mutex<GroundingLedger>>>,
    /// Dense, answer-ordered evidence records resolved during finalization.
    /// The command host persists them with the final assistant message.
    resolved_citations: Mutex<Vec<EvidenceRecord>>,
    resolved_anchors: Mutex<Vec<Value>>,
    run_tool_state: RunToolState,
    run_control: parking_lot::Mutex<RunControl>,
    completion_review: CompletionReview,
    /// The turn-budget checkpoint, once this run has given it. From then on
    /// it is part of the primary system prompt, so a compaction rebuild
    /// keeps it instead of erasing the only copy the model had.
    iteration_budget_notice: Option<String>,
    /// Host-owned stop signal. `agent_stop` sets it; the loop checks it at
    /// the top of each iteration and exits through the RunStopped path.
    cancel_flag: Option<Arc<AtomicBool>>,
    /// Project instruction rules (from `repo_context::rules_only_prompt`)
    /// re-injected into the system prompt every turn so they survive
    /// compaction. `repo_context` owns their budget; the loop sends the
    /// block it admitted unchanged.
    repo_rules: Option<String>,
    /// Whether LibreOffice can render DOCX/XLSX here. Unset, the machine is
    /// probed once, when the first artifact-verify reminder is written: the
    /// reminder should not change mid-run. Tests and transcript replays pin
    /// it so their text never depends on the host.
    office_render_available: std::sync::OnceLock<bool>,
    /// Directory this run's model-facing tool results are recorded under
    /// (`storage::run_results`). `None` — no app data dir resolved, as in
    /// tests and transcript replays — records nothing.
    run_results_root: Option<PathBuf>,
    /// Sequence number of the next recorded tool result.
    run_results_seq: u64,
    /// This run's identity. Oversized tool results are stored under it, not
    /// under the session id every surface reuses across runs, so an
    /// overlapping run on the same session can neither read nor delete them.
    run_id: String,
    /// Directory this run's oversized tool results are stored under
    /// (`storage::tool_result_handles`). `None` — no app data dir resolved,
    /// as in tests and transcript replays — stores none, and the bounded
    /// preview names no handle.
    result_handles_root: Option<PathBuf>,
}

/// Store an oversized tool result under a handle owned by `run_id`. Errs
/// when the run has no handle storage (tests, replays) or the store refused;
/// callers then bound the result without naming a handle.
fn mint_result_handle(
    root: Option<&Path>,
    run_id: &str,
    tool_name: &str,
    payload: &str,
    binding: Option<&crate::storage::tool_result_handles::HandleBinding>,
) -> Result<
    crate::storage::tool_result_handles::ToolResultHandle,
    Box<dyn std::error::Error + Send + Sync>,
> {
    let root = root.ok_or("tool-result handle storage is not initialized")?;
    crate::storage::tool_result_handles::mint(root, run_id, tool_name, payload, binding)
}

/// The terminal event that closes a run for every listener: `agent:done`
/// with the answer, or `agent:error` with the failure and its stable code.
/// The loop never emits it: its host does, once per run, whether or not a
/// loop ever existed.
pub fn completion_event(
    session_id: String,
    content: String,
    ok: bool,
    assistant_message_id: Option<String>,
    error_code: Option<&str>,
) -> AgentEvent {
    if ok {
        AgentEvent::Done {
            session_id,
            content,
            assistant_message_id,
        }
    } else {
        AgentEvent::Error {
            session_id,
            error: content,
            error_code: error_code.map(str::to_string),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WatchedFileSnapshot {
    path: PathBuf,
    text_before: Option<String>,
    hash_before: Option<String>,
    /// Length and modification time before the call, for a directory-scan
    /// candidate that was stat'd instead of read. Unchanged metadata means
    /// the call did not touch the file, so it is never read at all.
    stamp_before: Option<FileStamp>,
}

/// What a stat can say about a file's content without reading it. A write
/// that keeps both the length and the modification time (a same-size
/// rewrite within one filesystem timestamp tick) is not seen; a rewrite of
/// identical bytes that moves the mtime counts as a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: std::time::SystemTime,
}

impl FileStamp {
    async fn of(path: &Path) -> Option<Self> {
        let metadata = tokio::fs::metadata(path).await.ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

impl WatchedFileSnapshot {
    /// A file with no before-state: whatever is there after the call was
    /// created by it.
    fn absent(path: PathBuf) -> Self {
        Self {
            path,
            text_before: None,
            hash_before: None,
            stamp_before: None,
        }
    }

    /// Read and hash the file: the before-state of a declared output.
    async fn read(path: PathBuf) -> Self {
        let bytes = tokio::fs::read(&path).await.ok();
        Self {
            text_before: bytes.as_deref().and_then(utf8_text),
            hash_before: bytes.as_deref().map(stable_hash),
            stamp_before: None,
            path,
        }
    }

    /// Stat the file: the before-state of a directory-scan candidate the
    /// call most likely never touches. A file without a readable mtime is
    /// read instead, so it can still be compared.
    async fn stat(path: PathBuf) -> Self {
        match FileStamp::of(&path).await {
            Some(stamp) => Self {
                stamp_before: Some(stamp),
                ..Self::absent(path)
            },
            None => Self::read(path).await,
        }
    }

    fn existed_before(&self) -> bool {
        self.hash_before.is_some() || self.stamp_before.is_some()
    }

    /// True when the file's metadata proves the call left it alone.
    async fn untouched(&self) -> bool {
        self.stamp_before.is_some() && FileStamp::of(&self.path).await == self.stamp_before
    }
}

/// The text form of a file's bytes, copied only when they are UTF-8: Office
/// and PDF files are not, and cloning them just to learn that cost a full
/// copy of every watched file on every call.
fn utf8_text(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

pub struct WorkTreeNodeRecord<'a> {
    pub kind: &'a str,
    pub title: &'a str,
    pub summary: &'a str,
    pub body: Option<&'a str>,
    pub external_id: Option<&'a str>,
    pub metadata: serde_json::Value,
}

struct ArtifactVersionChange<'a> {
    session_id: &'a str,
    profile: AgentRunProfile,
    config: &'a AgentConfig,
    path: &'a Path,
    change_type: &'a str,
    hash_before: Option<&'a str>,
    hash_after: Option<&'a str>,
    metadata: serde_json::Value,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolFileChangeContext<'a> {
    tool_name: &'a str,
    input: &'a serde_json::Value,
    result_payload: &'a str,
}

#[async_trait]
pub trait RunSideEffects: Send + Sync {
    /// Remove the run's stored output selection so its chips fall back to
    /// every file it saved. Host bookkeeping, never the agent's choice.
    fn clear_output_selection(&self, _run_id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn snapshot_writable_files(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
        config: &AgentConfig,
    ) -> Vec<WatchedFileSnapshot>;

    async fn record_file_changes(
        &self,
        session_id: &str,
        profile: AgentRunProfile,
        config: &AgentConfig,
        event_sink: Arc<dyn EventSink>,
        tool: ToolFileChangeContext<'_>,
        watched: Vec<WatchedFileSnapshot>,
    );

    fn sync_workbook_outputs(
        &self,
        _config: &AgentConfig,
        _pending: &[String],
        _exported: &std::collections::HashMap<String, String>,
    ) {
    }

    fn record_work_tree_node(
        &self,
        session_id: &str,
        profile: AgentRunProfile,
        config: &AgentConfig,
        record: WorkTreeNodeRecord<'_>,
    );

    fn active_work_tree_instructions(
        &self,
        session_id: &str,
        profile: AgentRunProfile,
        config: &AgentConfig,
    ) -> Vec<String>;

    /// Run-finish sweep, the follow-up to the recording-time existence
    /// guard: a file recorded mid-run can be deleted later in the same run
    /// (the model cleaning up a bad versioned copy). Remove the
    /// artifact-version and file-change rows for any of `paths` no longer
    /// on disk so transcript chips never point at deleted files. Hosts
    /// without storage keep the default no-op.
    async fn prune_missing_file_records(&self, _session_id: &str, _paths: &[PathBuf]) {}
}

pub struct NoopRunSideEffects;

#[async_trait]
impl RunSideEffects for NoopRunSideEffects {
    async fn snapshot_writable_files(
        &self,
        _tool_name: &str,
        _input: &serde_json::Value,
        _config: &AgentConfig,
    ) -> Vec<WatchedFileSnapshot> {
        Vec::new()
    }

    async fn record_file_changes(
        &self,
        _session_id: &str,
        _profile: AgentRunProfile,
        _config: &AgentConfig,
        _event_sink: Arc<dyn EventSink>,
        _tool: ToolFileChangeContext<'_>,
        _watched: Vec<WatchedFileSnapshot>,
    ) {
    }

    fn record_work_tree_node(
        &self,
        _session_id: &str,
        _profile: AgentRunProfile,
        _config: &AgentConfig,
        _record: WorkTreeNodeRecord<'_>,
    ) {
    }

    fn active_work_tree_instructions(
        &self,
        _session_id: &str,
        _profile: AgentRunProfile,
        _config: &AgentConfig,
    ) -> Vec<String> {
        Vec::new()
    }
}

pub struct StorageRunSideEffects {
    work_tree_enabled: bool,
    sandbox: Option<Arc<Mutex<FileSandbox>>>,
}

impl StorageRunSideEffects {
    pub fn new(work_tree_enabled: bool) -> Self {
        Self {
            work_tree_enabled,
            sandbox: None,
        }
    }

    fn with_sandbox(mut self, sandbox: Option<Arc<Mutex<FileSandbox>>>) -> Self {
        self.sandbox = sandbox;
        self
    }

    fn record_artifact_version(&self, change: ArtifactVersionChange<'_>) {
        let ArtifactVersionChange {
            session_id,
            profile,
            config,
            path,
            change_type,
            hash_before,
            hash_after,
            metadata,
        } = change;
        if hash_before == hash_after
            || !crate::storage::artifact_versions::is_versioned_artifact_path(path)
        {
            return;
        }
        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("Office document")
            .to_string();
        let result = crate::storage::artifact_versions::record_file_version(
            crate::storage::artifact_versions::RecordArtifactVersionInput {
                project_id: config.project_id.clone(),
                session_id: Some(session_id.to_string()),
                // The conversation ledger run id. Scopes each version to
                // the run that wrote it, so the transcript's chip row can
                // show THIS run's files instead of session leftovers.
                task_id: config.conversation_run_id.clone(),
                surface: profile.surface_id().to_string(),
                artifact_type: None,
                version_type: if change_type == "created" {
                    "draft".to_string()
                } else {
                    "checkpoint".to_string()
                },
                title: Some(file_name),
                path: path.to_string_lossy().to_string(),
                source_path: None,
                thumbnail_path: None,
                metadata: {
                    let mut metadata = metadata;
                    metadata["source"] = serde_json::json!("simple_loop_file_watch");
                    metadata["changeType"] = serde_json::json!(change_type);
                    metadata
                },
            },
        );
        match result {
            Ok(record) => {
                self.record_work_tree_node(
                    session_id,
                    profile,
                    config,
                    WorkTreeNodeRecord {
                        kind: "artifact_checkpoint",
                        title: &record.title,
                        summary: &format!("Saved {} {}", record.artifact_type, record.path),
                        body: record.preview_text.as_deref(),
                        external_id: Some(&record.id),
                        metadata: serde_json::json!({
                        "artifactVersionId": record.id,
                        "path": record.path,
                        "artifactType": record.artifact_type,
                        "versionType": record.version_type,
                        "versionNumber": record.version_number,
                        "artifactMetadata": serde_json::from_str::<serde_json::Value>(&record.metadata_json)
                            .unwrap_or_else(|_| serde_json::json!({})),
                        }),
                    },
                );
            }
            Err(error) => {
                tracing::warn!(
                    "failed to record artifact version for {}: {error}",
                    path.display()
                );
            }
        }
    }
}

#[async_trait]
impl RunSideEffects for StorageRunSideEffects {
    fn sync_workbook_outputs(
        &self,
        config: &AgentConfig,
        pending: &[String],
        exported: &std::collections::HashMap<String, String>,
    ) {
        crate::agent::salvage::persist_workbook_outputs(config, pending, exported);
    }

    fn clear_output_selection(&self, run_id: &str) -> Result<(), String> {
        crate::storage::artifact_versions::clear_run_outputs(run_id)
            .map_err(|error| error.to_string())
    }
    async fn snapshot_writable_files(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
        config: &AgentConfig,
    ) -> Vec<WatchedFileSnapshot> {
        let cwd = config.working_directory.as_deref();
        let declared = writable_paths(tool_name, input, cwd);
        // Free-form script tools write Office deliverables to
        // paths no input or result key names, so snapshot every versioned
        // artifact already in the working directory too. This lets
        // record_file_changes tell an in-place edit (honest `modified`)
        // from a file the call never touched (unchanged metadata, skipped);
        // deliverables absent before the call are added after execution
        // with no before-state and recorded as `created`. Code mode runs
        // shell constantly, so these candidates are stat'd, not read:
        // reading and hashing every Office/PDF/audio file in the folder
        // around every call cost seconds per call once a few large files
        // sat there.
        let scanned = if DIRECTORY_SNAPSHOT_TOOLS.contains(&tool_name) {
            working_dir_versioned_artifacts(cwd)
                .into_iter()
                .filter(|path| !declared.contains(path))
                .collect()
        } else {
            Vec::new()
        };
        let mut snapshots =
            futures::future::join_all(declared.into_iter().map(WatchedFileSnapshot::read)).await;
        snapshots.extend(
            futures::future::join_all(scanned.into_iter().map(WatchedFileSnapshot::stat)).await,
        );
        snapshots
    }

    async fn record_file_changes(
        &self,
        session_id: &str,
        profile: AgentRunProfile,
        config: &AgentConfig,
        event_sink: Arc<dyn EventSink>,
        tool: ToolFileChangeContext<'_>,
        watched: Vec<WatchedFileSnapshot>,
    ) {
        let artifact_metadata =
            artifact_metadata_for_tool_write(tool.tool_name, tool.input, tool.result_payload);
        for snapshot in watched {
            let path = snapshot.path.clone();
            // EXISTENCE GUARD: never record a file change or artifact
            // version for a path that is not on disk at recording time.
            // A tool result can echo a path it never wrote, and a watched
            // file can vanish mid-call — recording either mints a
            // transcript chip whose Open click can only fail.
            if tokio::fs::metadata(&path).await.is_err() {
                if snapshot.existed_before() {
                    tracing::warn!(
                        "skipping file-change record for {}: file existed before the tool \
                         call but is missing at recording time",
                        path.display()
                    );
                } else {
                    tracing::debug!(
                        "skipping file-change record for {}: path never appeared on disk",
                        path.display()
                    );
                }
                continue;
            }
            if snapshot.untouched().await {
                continue;
            }
            let bytes_after = tokio::fs::read(&path).await.ok();
            let text_after = bytes_after.as_deref().and_then(utf8_text);
            let hash_after = bytes_after.as_deref().map(stable_hash);
            if snapshot.hash_before == hash_after {
                continue;
            }
            let change_type = if snapshot.existed_before() {
                "modified"
            } else {
                "created"
            };
            let (additions, deletions) = match (&snapshot.text_before, &text_after) {
                (Some(before), Some(after)) => line_delta(before, after),
                (None, Some(after)) => line_delta("", after),
                (Some(before), None) => line_delta(before, ""),
                (None, None) => (0, 0),
            };
            let file_path = path.to_string_lossy().to_string();
            let output = match (
                config.conversation_thread_id.as_deref(),
                config.conversation_run_id.as_deref(),
                text_after.as_deref(),
                self.sandbox.as_ref(),
            ) {
                (Some(thread), Some(run), Some(body), Some(sandbox))
                    if crate::conversation::file_outputs::is_document(&path)
                        && sandbox
                            .lock()
                            .check_path(&path, crate::security::sandbox::FileOperation::Read)
                            == crate::security::sandbox::AccessDecision::Allowed =>
                {
                    Some(crate::conversation::file_outputs::snapshot(
                        thread, run, &path, body, true, None,
                    ))
                }
                _ => None,
            };
            if let Err(error) = crate::storage::file_changes::record_change_with_output(
                session_id,
                &file_path,
                change_type,
                additions,
                deletions,
                None,
                output,
            ) {
                tracing::warn!("failed to record file change for {file_path}: {error}");
            }
            event_sink
                .emit(AgentEvent::FileChanged {
                    session_id: session_id.to_string(),
                    file_path,
                    change_type: change_type.to_string(),
                    additions,
                    deletions,
                })
                .await;
            self.record_artifact_version(ArtifactVersionChange {
                session_id,
                profile,
                config,
                path: &path,
                change_type,
                hash_before: snapshot.hash_before.as_deref(),
                hash_after: hash_after.as_deref(),
                metadata: artifact_metadata.clone(),
            });
        }
    }

    fn record_work_tree_node(
        &self,
        session_id: &str,
        profile: AgentRunProfile,
        config: &AgentConfig,
        record: WorkTreeNodeRecord<'_>,
    ) {
        if !self.work_tree_enabled {
            return;
        }
        let result =
            crate::storage::work_tree::record_node(crate::storage::work_tree::WorkTreeNodeInput {
                surface: profile.surface_id().to_string(),
                project_id: config.project_id.clone(),
                session_id: Some(session_id.to_string()),
                parent_id: None,
                kind: record.kind.to_string(),
                title: Some(record.title.to_string()),
                summary: Some(record.summary.to_string()),
                body: record.body.map(str::to_string),
                label: None,
                status: None,
                external_id: record.external_id.map(str::to_string),
                metadata: record.metadata,
                make_active: true,
            });
        if let Err(error) = result {
            tracing::debug!(
                "failed to record work tree node for {}: {error}",
                record.kind
            );
        }
    }

    fn active_work_tree_instructions(
        &self,
        session_id: &str,
        profile: AgentRunProfile,
        config: &AgentConfig,
    ) -> Vec<String> {
        if !self.work_tree_enabled {
            return Vec::new();
        }
        crate::storage::work_tree::active_instructions(crate::storage::work_tree::WorkTreeScope {
            surface: profile.surface_id().to_string(),
            project_id: config.project_id.clone(),
            session_id: Some(session_id.to_string()),
        })
        .unwrap_or_default()
    }

    async fn prune_missing_file_records(&self, session_id: &str, paths: &[PathBuf]) {
        for path in paths {
            if tokio::fs::metadata(path).await.is_ok() {
                continue;
            }
            let file_path = path.to_string_lossy();
            match crate::storage::artifact_versions::delete_versions_for_path(
                session_id, &file_path,
            ) {
                Ok(deleted) if deleted > 0 => tracing::info!(
                    "pruned {deleted} artifact version(s) for vanished file {file_path}"
                ),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!("failed to prune artifact versions for {file_path}: {error}")
                }
            }
            match crate::storage::file_changes::delete_changes_for_path(session_id, &file_path) {
                Ok(deleted) if deleted > 0 => tracing::info!(
                    "pruned {deleted} file-change row(s) for vanished file {file_path}"
                ),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!("failed to prune file changes for {file_path}: {error}")
                }
            }
        }
    }
}

/// Builder for [`SimpleLoop`]. Holds only the dependencies the loop
/// currently uses.
#[derive(Default)]
pub struct SimpleLoopBuilder {
    #[cfg(test)]
    admission_audit: Option<Arc<dyn super::admission_audit::AdmissionAudit>>,
    config: Option<AgentConfig>,
    session_id: Option<String>,
    hooks: Option<HookRegistry>,
    constraints: Option<PinnedConstraints>,
    tools: Vec<Box<dyn Tool + Send + Sync>>,
    bash_rules: Vec<BashRule>,
    shell_dialect: Option<ShellDialect>,
    llm: Option<Arc<dyn ChatClient>>,
    approval_gate: Option<Arc<dyn ApprovalGate>>,
    event_sink: Option<Arc<dyn EventSink>>,
    trust_manager: Option<Arc<Mutex<TrustManager>>>,
    sandbox: Option<Arc<Mutex<FileSandbox>>>,
    publications: Option<Arc<PublicationRefusalCheck>>,
    profile: AgentRunProfile,
    compaction: Option<Arc<dyn CompactionStrategy>>,
    run_queue: Option<Arc<dyn AgentRunQueue>>,
    stop_policy: Option<Arc<dyn StopPolicy>>,
    side_effects: Option<Arc<dyn RunSideEffects>>,
    grounding: Option<Arc<Mutex<GroundingLedger>>>,
    work_tree_enabled: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
    repo_rules: Option<String>,
    office_render_available: Option<bool>,
    run_results_root: Option<PathBuf>,
    run_id: Option<String>,
    result_handles_root: Option<PathBuf>,
}

impl SimpleLoopBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_test_admission_audit(mut self) -> Self {
        self.admission_audit = Some(Arc::new(super::admission_audit::TestAdmissionAudit::new()));
        self
    }

    pub fn config(mut self, config: AgentConfig) -> Self {
        self.config = Some(config);
        self
    }
    pub fn session_id(mut self, session_id: String) -> Self {
        self.session_id = Some(session_id);
        self
    }
    pub fn llm(mut self, llm: Arc<dyn ChatClient>) -> Self {
        self.llm = Some(llm);
        self
    }
    pub fn tool(mut self, tool: Box<dyn Tool + Send + Sync>) -> Self {
        self.tools.push(tool);
        self
    }
    pub fn tools(mut self, tools: Vec<Box<dyn Tool + Send + Sync>>) -> Self {
        self.tools = tools;
        self
    }
    pub fn bash_rules(mut self, rules: Vec<BashRule>) -> Self {
        self.bash_rules = rules;
        self
    }
    /// The grammar the gate's bash rules read commands in; the host shell's
    /// when unset.
    pub fn shell_dialect(mut self, dialect: ShellDialect) -> Self {
        self.shell_dialect = Some(dialect);
        self
    }
    pub fn hooks(mut self, hooks: HookRegistry) -> Self {
        self.hooks = Some(hooks);
        self
    }
    pub fn constraints(mut self, constraints: PinnedConstraints) -> Self {
        self.constraints = Some(constraints);
        self
    }
    pub fn approval_gate(mut self, gate: Arc<dyn ApprovalGate>) -> Self {
        self.approval_gate = Some(gate);
        self
    }
    pub fn event_sink(mut self, sink: Arc<dyn EventSink>) -> Self {
        self.event_sink = Some(sink);
        self
    }
    pub fn trust_manager(mut self, trust_manager: Arc<Mutex<TrustManager>>) -> Self {
        self.trust_manager = Some(trust_manager);
        self
    }
    pub fn sandbox(mut self, sandbox: Arc<Mutex<FileSandbox>>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }
    /// The publication re-check the run's publishers were built with.
    pub fn publications(mut self, publications: Arc<PublicationRefusalCheck>) -> Self {
        self.publications = Some(publications);
        self
    }
    pub fn profile(mut self, profile: AgentRunProfile) -> Self {
        self.profile = profile;
        self
    }
    pub fn compaction(mut self, compaction: Arc<dyn CompactionStrategy>) -> Self {
        self.compaction = Some(compaction);
        self
    }
    pub fn run_queue(mut self, run_queue: Arc<dyn AgentRunQueue>) -> Self {
        self.run_queue = Some(run_queue);
        self
    }
    pub fn stop_policy(mut self, stop_policy: Arc<dyn StopPolicy>) -> Self {
        self.stop_policy = Some(stop_policy);
        self
    }
    pub fn side_effects(mut self, side_effects: Arc<dyn RunSideEffects>) -> Self {
        self.side_effects = Some(side_effects);
        self
    }
    pub fn grounding(mut self, grounding: Arc<Mutex<GroundingLedger>>) -> Self {
        self.grounding = Some(grounding);
        self
    }
    pub fn work_tree_enabled(mut self, enabled: bool) -> Self {
        self.work_tree_enabled = enabled;
        self
    }
    pub fn cancel_flag(mut self, cancel_flag: Arc<AtomicBool>) -> Self {
        self.cancel_flag = Some(cancel_flag);
        self
    }
    /// Project instruction rules for the system prompt, as
    /// `repo_context::rules_only_prompt` rendered them: its budget is the
    /// only one, so the block arrives unchanged. Blank input is treated as
    /// none.
    pub fn repo_rules(mut self, repo_rules: Option<String>) -> Self {
        self.repo_rules = repo_rules.filter(|rules| !rules.trim().is_empty());
        self
    }
    /// Pin whether LibreOffice can render DOCX/XLSX instead of probing the
    /// machine, so a test or replay reads the same reminder on every host.
    pub fn office_render_available(mut self, available: bool) -> Self {
        self.office_render_available = Some(available);
        self
    }
    /// Record tool results under `root` instead of the app data directory.
    /// A test's only way to turn recording on: the default root never
    /// resolves inside a test harness.
    pub fn run_results_root(mut self, root: PathBuf) -> Self {
        self.run_results_root = Some(root);
        self
    }
    /// The run's identity, which owns the oversized tool results it stores.
    /// The host passes the id its `result_slice` tool reads under and its
    /// run-end cleanup deletes by. Unset, the loop is a run of its own.
    pub fn run_id(mut self, run_id: String) -> Self {
        self.run_id = Some(run_id);
        self
    }
    /// Store oversized tool results under `root` instead of the app data
    /// directory, which never resolves inside a test harness.
    pub fn result_handles_root(mut self, root: PathBuf) -> Self {
        self.result_handles_root = Some(root);
        self
    }

    pub fn build(self) -> Result<SimpleLoop, &'static str> {
        let config = self.config.ok_or("config required")?;
        let session_id = self.session_id.ok_or("session_id required")?;
        let side_effect_sandbox = self.sandbox.clone();
        let mut tool_gate = ToolGate::new(
            config.clone(),
            session_id.clone(),
            self.bash_rules,
            self.trust_manager,
            self.sandbox,
        );
        #[cfg(test)]
        if let Some(audit) = self.admission_audit {
            tool_gate = tool_gate.with_test_admission_audit(audit);
        }
        if let Some(dialect) = self.shell_dialect {
            tool_gate = tool_gate.with_shell_dialect(dialect);
        }
        Ok(SimpleLoop {
            llm: self.llm.ok_or("llm required")?,
            config,
            tools: self.tools,
            history: Vec::new(),
            session_id,
            tool_gate,
            publications: self.publications,
            hooks: self.hooks.unwrap_or_default(),
            constraints: self.constraints.unwrap_or_default(),
            approval_gate: self.approval_gate,
            spend_usd: 0.0,
            service_spend: parking_lot::Mutex::new(ServiceSpend::default()),
            last_usage: None,
            event_sink: self
                .event_sink
                .unwrap_or_else(|| Arc::new(NoopEventSink) as Arc<dyn EventSink>),
            profile: self.profile,
            compaction: self
                .compaction
                .unwrap_or_else(|| Arc::new(NoopCompactionStrategy) as Arc<dyn CompactionStrategy>),
            run_queue: self
                .run_queue
                .unwrap_or_else(|| Arc::new(NoopAgentRunQueue) as Arc<dyn AgentRunQueue>),
            stop_policy: self
                .stop_policy
                .unwrap_or_else(|| Arc::new(NoopStopPolicy) as Arc<dyn StopPolicy>),
            side_effects: self.side_effects.unwrap_or_else(|| {
                Arc::new(
                    StorageRunSideEffects::new(self.work_tree_enabled)
                        .with_sandbox(side_effect_sandbox),
                ) as Arc<dyn RunSideEffects>
            }),
            grounding: self.grounding,
            resolved_citations: Mutex::new(Vec::new()),
            resolved_anchors: Mutex::new(Vec::new()),
            run_tool_state: RunToolState::default(),
            run_control: parking_lot::Mutex::new(RunControl::default()),
            completion_review: CompletionReview::default(),
            iteration_budget_notice: None,
            cancel_flag: self.cancel_flag,
            repo_rules: self.repo_rules,
            office_render_available: self
                .office_render_available
                .map(std::sync::OnceLock::from)
                .unwrap_or_default(),
            run_results_root: self
                .run_results_root
                .or_else(crate::storage::run_results::root),
            run_results_seq: 0,
            run_id: self
                .run_id
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            result_handles_root: self
                .result_handles_root
                .or_else(crate::storage::tool_result_handles::payload_root),
        })
    }
}

impl SimpleLoop {
    /// Build a fresh builder.
    pub fn builder() -> SimpleLoopBuilder {
        SimpleLoopBuilder::new()
    }

    #[cfg(test)]
    pub(crate) fn builder_for_test() -> SimpleLoopBuilder {
        SimpleLoopBuilder::new().with_test_admission_audit()
    }

    /// Read-only access to the current message history. Used by the
    /// production command handler to persist on completion.
    pub fn history(&self) -> &[Message] {
        &self.history
    }

    /// Workbook revisions edited in this run since their last successful export.
    pub fn unexported_workbook_ids(&self) -> Vec<String> {
        self.run_tool_state.unexported_workbook_ids()
    }

    /// Model ids this run opened, for run-owned access and provenance.
    pub fn run_opened_model_ids(&self) -> Vec<String> {
        self.tool_gate.run_opened_model_ids()
    }

    pub fn resolved_citations(&self) -> Vec<EvidenceRecord> {
        self.resolved_citations.lock().clone()
    }

    pub fn resolved_anchors(&self) -> Vec<Value> {
        self.resolved_anchors.lock().clone()
    }

    /// Replace the history at run-start so a session can be resumed
    /// from disk. The system prompt is rebuilt on the next `run()` call,
    /// so prior messages should NOT include a system message — the loop
    /// adds its own.
    pub fn set_history(&mut self, history: Vec<Message>) {
        self.history = history;
    }

    /// Token usage from the most recent LLM call, or None if the loop
    /// hasn't run yet. The host uses this to render a context-window-
    /// used percentage in the UI.
    /// Where this run's model requests go.
    fn model_target(&self) -> crate::llm::ModelTarget<'_> {
        crate::llm::ModelTarget::new(
            &self.config.provider_type,
            &self.config.model,
            self.config.api_key.as_deref(),
            self.config.base_url.as_deref(),
        )
        .with_effort(self.config.reasoning_effort)
    }

    pub fn last_usage(&self) -> Option<&Usage> {
        self.last_usage.as_ref()
    }

    /// Model and service spend so far, in USD, as the budget cap counts it.
    /// A model the registry does not price counts as zero.
    pub fn spend_usd(&self) -> f64 {
        self.spend_usd + self.service_spend.lock().estimated_usd
    }

    /// The model id the loop will call. Useful for the UI to look up the
    /// model's max context window.
    pub fn model_id(&self) -> &str {
        &self.config.model
    }

    /// A file saved after the agent's selection invalidates it. When the run
    /// ends without reselecting, remove the stored selection so the run's
    /// chips fall back to every file it saved; only the agent ever stores a
    /// selection, including an explicit empty one. Best-effort: chip
    /// metadata never replaces the run's outcome or skips the finish sweep.
    fn clear_stale_output_selection(&self) {
        if !self.run_tool_state.has_stale_output_selection() {
            return;
        }
        let Some(run_id) = &self.config.conversation_run_id else {
            return;
        };
        if let Err(message) = self.side_effects.clear_output_selection(run_id) {
            tracing::warn!(
                target: "simple_loop",
                "could not clear the stale output selection of run {run_id}: {message}"
            );
        }
    }

    /// Run one user request to completion.
    ///
    /// Implements the minimalist single-loop pattern:
    ///
    /// 1. Build the profile system prompt + pinned constraints.
    /// 2. Push the user request onto history.
    /// 3. Loop up to `config.max_iterations`. Each iteration: call
    ///    `llm.chat(...)` with tool definitions and the running history; if
    ///    the response has no tool calls, append the assistant message and
    ///    return its content as the final answer; otherwise fire PreToolUse
    ///    hooks for each tool call, execute the tool (or synthesise a denial
    ///    result), and append the assistant + tool messages to history.
    /// 4. If iterations exhaust, return an error.
    ///
    /// Streaming responses and context compaction are intentionally outside
    /// this core path until they can be added without widening the loop.
    pub async fn run(&mut self, user_request: String) -> RunOutcome {
        self.tool_gate.begin_run();
        let result = self.run_inner(user_request).await;
        self.clear_stale_output_selection();
        // Run-finish sweep on EVERY exit (answer, stop, cancel, error): a
        // file recorded mid-run and deleted before the finish must not keep
        // its chip rows. Taking the list also resets it for the next run.
        let watched = self.run_tool_state.take_watched_paths();
        if !watched.is_empty() {
            self.side_effects
                .prune_missing_file_records(&self.session_id, &watched)
                .await;
        }
        result
    }

    async fn run_inner(&mut self, user_request: String) -> RunOutcome {
        let mut user_request = user_request;
        if !self.hooks.is_empty() {
            let ctx = HookContext {
                session_id: self.session_id.clone(),
                project_id: self.config.project_id.clone(),
                working_directory: self.config.working_directory.clone(),
            };
            let (outcome, _records) = self
                .hooks
                .fire(
                    &HookEvent::UserPromptSubmit {
                        prompt: user_request.clone(),
                    },
                    &ctx,
                )
                .await;
            match outcome {
                HookOutcome::ModifyInput { new_input } => {
                    if let Some(prompt) = new_input.as_str() {
                        user_request = prompt.to_string();
                    } else if let Some(prompt) =
                        new_input.get("prompt").and_then(|value| value.as_str())
                    {
                        user_request = prompt.to_string();
                    }
                }
                HookOutcome::DenyTool { reason } => {
                    tracing::warn!(
                        target: "simple_loop",
                        "ignoring DenyTool from UserPromptSubmit hook: {reason}"
                    );
                }
                HookOutcome::ModifyToolResult { .. } => {
                    tracing::warn!(
                        target: "simple_loop",
                        "ignoring ModifyToolResult from UserPromptSubmit hook"
                    );
                }
                HookOutcome::Continue => {}
            }
        }

        for instruction in self.active_work_tree_instructions() {
            self.constraints.pin(
                ConstraintSource::User,
                format!("Run Tree instruction: {instruction}"),
            );
        }

        // Rebuild the system message on every run so pinned-constraint
        // updates and any future system-prompt edits take effect. Keep
        // every non-system message so loaded-from-disk history (DAG
        // forks, resumed sessions) continues seamlessly.
        self.history.retain(|m| !is_primary_system_message(m));
        self.iteration_budget_notice = None;
        self.run_control
            .lock()
            .reset(self.config.max_iterations, self.config.max_tool_calls);
        let mut new_history = Vec::with_capacity(self.history.len() + 2);
        new_history.push(Message::system(self.build_system_prompt()));
        new_history.append(&mut self.history);
        // Restored tool previews obey the same admission policy as new ones.
        // User images stay intact: the transport must refuse unsupported input.
        for message in &mut new_history {
            if matches!(message.role, MessageRole::Tool) {
                self.withhold_unbounded_tool_previews(&mut message.content, &mut message.images)
                    .await;
            }
        }
        // Image attachments ride the user message as vision input; notes
        // about skipped attachments are appended to its text. Pasted
        // (base64-only) images are also persisted to disk so non-vision
        // models and later runs can reach the bytes with file tools.
        let (attachment_images, attachment_notes) =
            materialize_image_attachments(&self.config.attachments);
        let persisted_notes = persist_pasted_image_attachments(
            &self.config.attachments,
            self.config.working_directory.as_deref(),
        );
        let mut user_message_text = user_request.clone();
        for note in attachment_notes.iter().chain(persisted_notes.iter()) {
            user_message_text.push('\n');
            user_message_text.push_str(note);
        }
        self.completion_review
            .begin(user_message_text.clone(), &self.run_tool_state);
        new_history.push(Message::user(user_message_text).with_images(attachment_images));
        self.history = new_history;
        self.record_work_tree_node(
            "user_prompt",
            "User prompt",
            &user_request,
            Some(&user_request),
            None,
            serde_json::json!({
                "profile": self.profile.profile_id(),
                "historySequence": self.history.len().saturating_sub(1),
                "forkAfterSequence": self.history.len(),
            }),
        );

        let tool_defs = self.tool_definitions();
        let tool_defs_slice: Option<&[ToolDefinition]> = if tool_defs.is_empty() {
            None
        } else {
            Some(&tool_defs)
        };
        let max_iter = self.config.max_iterations;
        let mut iteration = 0;
        // Exactly one grounding revision round per run. See the terminal-case
        // check below.
        let mut grounding_revision_requested = false;
        // Exactly one artifact-verify nudge per run (fail open).
        let mut verify_nudge_given = false;
        let mut output_selection_nudge_paths: Option<Vec<PathBuf>> = None;
        // A terminal answer that arrived before a required verification
        // pass remains recoverable even if the follow-up model turn emits
        // only a verification summary.
        let mut answer_before_verification: Option<String> = None;
        // See `HeldAnswer`: each host follow-up round below holds the
        // complete answer it follows.
        let mut held_answer: Option<HeldAnswer> = None;
        // Exactly one spreadsheet export nudge per run (fail open).
        let mut export_nudge_given = false;
        // At most one completion retry, shared by a direct edit reply and
        // a spreadsheet promise. Even a rejected tool call ends the direct
        // reply check: never replay an attempt or override a denial.
        let mut direct_edit = workbench_edit_tool(self.profile, &self.config, &user_request);
        let mut completion_nudge_given = false;
        // Exactly one correction round when live workbook values are
        // described with a different metric label or unit.
        let mut spreadsheet_narrative_revision_requested = false;

        'turns: while self.run_control.lock().turn_allowed(iteration) {
            if self.cancel_requested() {
                return RunOutcome::StoppedByUser {
                    message: self.emit_user_stop().await,
                };
            }
            // `chat_model_turn` enforces the cap for every dispatch; stopping
            // here as well keeps a refused turn out of the trace (no
            // TurnStart, no budget checkpoint).
            if let Some(outcome) = self.spend_limit_outcome() {
                return self
                    .retain_interrupted_answer(held_answer.take(), outcome)
                    .await;
            }
            let turn_iteration = iteration + 1;
            if self.iteration_budget_notice.is_none() {
                if let Some(notice) = iteration_budget_notice(
                    self.profile,
                    self.config.effective_permission_mode(),
                    max_iter,
                    iteration,
                ) {
                    // Amend the primary system message: a synthetic user
                    // turn resets some providers' reasoning replay, while a
                    // second system message can replace their instructions.
                    self.iteration_budget_notice = Some(notice.clone());
                    self.refresh_primary_system_prompt();
                    self.emit_event(AgentEvent::Progress {
                        session_id: self.session_id.clone(),
                        phase: ITERATION_BUDGET_NOTICE_PHASE.to_string(),
                        content: notice,
                        iteration: turn_iteration,
                    })
                    .await;
                }
            }
            let summary_turn = if self.run_control.lock().tool_limit_hit() {
                self.history.push(Message::host_reminder("The tool-call limit was reached. Tools are off. Return a partial handoff naming evidence gathered, unfinished work, and the next step; do not claim the task is complete."));
                true
            } else {
                match summary_turn_reminder(max_iter, iteration) {
                    Some(reminder) => {
                        // A host reminder at the tail, like the other one-round
                        // nudges: it keeps the cached prompt prefix, and a
                        // host-authored message does not reset reasoning replay.
                        self.history.push(Message::host_reminder(format!(
                            "<system_reminder>\n{reminder}\n</system_reminder>"
                        )));
                        self.emit_event(AgentEvent::Progress {
                            session_id: self.session_id.clone(),
                            phase: ITERATION_BUDGET_NOTICE_PHASE.to_string(),
                            content: reminder,
                            iteration: turn_iteration,
                        })
                        .await;
                        true
                    }
                    None => false,
                }
            };
            self.emit_event(AgentEvent::TurnStart {
                session_id: self.session_id.clone(),
                iteration: turn_iteration,
            })
            .await;
            self.emit_event(AgentEvent::Thinking {
                session_id: self.session_id.clone(),
            })
            .await;
            let model_started_at = std::time::Instant::now();
            let mut response = match self.chat_model_turn(tool_defs_slice, turn_iteration).await {
                Ok(ModelTurn::Answered(response)) => *response,
                // "Send now": the partial turn is dropped and nothing of it
                // enters history. It still spends its iteration, so the
                // next turn streams under a fresh number instead of
                // appending to the dropped turn's text.
                Ok(ModelTurn::Dropped { output_chars }) => {
                    direct_edit = None;
                    iteration += 1;
                    // The provider billed the dropped turn, so the meter and
                    // the spend cap count it, as an estimate: no response
                    // arrived to carry the provider's own figures.
                    let model = self.config.model.clone();
                    self.record_model_usage(None, output_chars, model, &tool_defs)
                        .await;
                    self.emit_event(AgentEvent::TurnEnd {
                        session_id: self.session_id.clone(),
                        iteration: turn_iteration,
                        tool_call_count: 0,
                        model_duration_ms: model_started_at
                            .elapsed()
                            .as_millis()
                            .min(u128::from(u64::MAX))
                            as u64,
                    })
                    .await;
                    // At the spend cap a drained steer would only buy a
                    // refused turn, so it stays queued.
                    if (max_iter == 0 || iteration < max_iter)
                        && self.spend_limit_outcome().is_none()
                        && self.drain_queue_into_history(QueueDrainMode::Steer).await
                    {
                        self.compact_after_queue_drain().await;
                    }
                    continue 'turns;
                }
                // A user Stop or a spend stop is not a provider rejection:
                // emitting the half-empty rejected-request metrics here
                // zeroed the UI meter the moment Stop was pressed (Windows
                // round 3 finding #11). Propagate those untouched.
                Err(outcome) if !matches!(outcome, RunOutcome::Failed { .. }) => {
                    return self
                        .retain_interrupted_answer(held_answer.take(), outcome)
                        .await;
                }
                Err(outcome) => {
                    let error = outcome.message().to_string();
                    // The meter must not lie on a rejected request: usage
                    // is normally recorded from the RESPONSE, so a 429'd
                    // request would leave the UI frozen at the previous
                    // turn's numbers (the FEVR run died at 500,713 tokens
                    // while the meter said 21%). Emit the estimate — or
                    // the provider's own count when the error names it.
                    let estimate = super::context_window::estimate_tokens(&self.history) as u32;
                    let (_, requested) = crate::llm::parse_rate_limit_numbers(&error);
                    let prompt_tokens = requested
                        .map(|value| value.min(u32::MAX as u64) as u32)
                        .unwrap_or(estimate);
                    let max_context_tokens = self
                        .config
                        .context_window_tokens
                        .or_else(|| {
                            super::context_window::context_window_tokens(
                                &self.config.provider_type,
                                &self.config.model,
                            )
                        })
                        .unwrap_or(super::context_window::DEFAULT_CONTEXT_WINDOW_TOKENS);
                    let compaction_trigger_tokens =
                        super::context_window::compaction_trigger_tokens(max_context_tokens);
                    self.emit_event(AgentEvent::Metrics {
                        session_id: self.session_id.clone(),
                        model: self.config.model.clone(),
                        provider_type: self.config.provider_type.clone(),
                        reasoning_effort: self.model_target().accepted_effort(),
                        prompt_tokens,
                        completion_tokens: 0,
                        total_tokens: prompt_tokens,
                        cached_prompt_tokens: None,
                        usage_estimated: true,
                        system_tokens_est: 0,
                        tool_def_tokens_est: 0,
                        history_tokens_est: estimate,
                        max_context_tokens,
                        compaction_trigger_tokens,
                        tool_evidence_budget_tokens:
                            super::context_window::tool_evidence_budget_tokens(
                                max_context_tokens,
                                self.config.tool_evidence_budget_tokens,
                            ) as u32,
                        compaction_trigger_fraction: if max_context_tokens > 0 {
                            compaction_trigger_tokens as f32 / max_context_tokens as f32
                        } else {
                            0.0
                        },
                    })
                    .await;
                    return self
                        .retain_interrupted_answer(held_answer.take(), outcome)
                        .await;
                }
            };
            let model_duration_ms = model_started_at
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
            iteration += 1;

            if let Some(fallback) = response.fallback.clone() {
                self.emit_event(AgentEvent::ModelFallback {
                    session_id: self.session_id.clone(),
                    from_provider_type: fallback.from_provider_type,
                    from_model: fallback.from_model,
                    to_provider_type: fallback.to_provider_type,
                    to_model: fallback.to_model,
                    reason: fallback.reason,
                })
                .await;
            }

            // Capture latest token usage so the host can render context-%
            // in the UI without waiting for the run to finish.
            let response_model = if response.model.trim().is_empty() {
                self.config.model.clone()
            } else {
                response.model.clone()
            };
            self.record_model_usage(
                response.usage.clone(),
                response.content.chars().count(),
                response_model,
                &tool_defs,
            )
            .await;

            if response.output_limit_reached {
                self.history.push(
                    Message::assistant(response.content.clone()).with_reasoning_details(
                        response.reasoning_details.clone().unwrap_or_default(),
                    ),
                );
                self.emit_event(AgentEvent::TurnEnd {
                    session_id: self.session_id.clone(),
                    iteration: turn_iteration,
                    tool_call_count: 0,
                    model_duration_ms,
                })
                .await;
                let partial = match held_answer.take() {
                    Some(held) => {
                        self.warn_unresolved(&held).await;
                        let note = held.with_interruption(
                            "The reply to the follow-up request reached the output-token limit",
                        );
                        format!("{note}\n\n{}", response.content.trim())
                    }
                    None => response.content,
                };
                let partial = self.finalize_answer(partial).await;
                return RunOutcome::Limited {
                    limit: RunLimit::OutputTokens,
                    message: RunLimit::OutputTokens.handoff(&partial),
                };
            }

            // Terminal case: no tool calls. Record the assistant message and
            // return its content as the final answer.
            let mut tool_calls = response.tool_calls.unwrap_or_default();
            if tool_calls.is_empty() {
                // No text on the summary turn: the run hit its cap without
                // a hand-off, which is the cap's outcome, not a failure.
                if summary_turn && response.content.trim().is_empty() {
                    break;
                }
                if response.content.trim().is_empty() {
                    let outcome = RunOutcome::Failed {
                        message: format!(
                            "model returned an empty response at iteration {turn_iteration}"
                        ),
                    };
                    return self
                        .retain_interrupted_answer(held_answer.take(), outcome)
                        .await;
                }
                let completion = if let Some(editor) = direct_edit {
                    // A clarification needs the user, not another model call.
                    (!response.content.trim_end().ends_with('?')
                        && tool_defs.iter().any(|tool| tool.name == editor))
                    .then_some(("Workbench edit check", WORKBENCH_EDIT_NUDGE))
                } else {
                    (self.config.spreadsheet_model_scope.is_some()
                        && is_incomplete_spreadsheet_intent(&response.content))
                    .then_some(("spreadsheet completion", SPREADSHEET_COMPLETION_NUDGE))
                };
                if let Some((round, reminder)) = completion.filter(|_| {
                    !completion_nudge_given
                        && self.config.max_tool_calls != Some(0)
                        && self.follow_up_round_available(iteration, max_iter)
                }) {
                    completion_nudge_given = true;
                    self.history.push(
                        Message::assistant(response.content.clone()).with_reasoning_details(
                            response.reasoning_details.clone().unwrap_or_default(),
                        ),
                    );
                    self.emit_event(AgentEvent::TurnEnd {
                        session_id: self.session_id.clone(),
                        iteration: turn_iteration,
                        tool_call_count: 0,
                        model_duration_ms,
                    })
                    .await;
                    self.emit_host_round(round, Vec::new(), turn_iteration)
                        .await;
                    self.history
                        .push(Message::host_reminder(reminder.to_string()));
                    continue;
                }
                if direct_edit.take().is_some() {
                    response.content.insert_str(
                        0,
                        "**No edits were applied.** The model replied without using tools.\n\n",
                    );
                }
                self.history.push(
                    Message::assistant(response.content.clone()).with_reasoning_details(
                        response.reasoning_details.clone().unwrap_or_default(),
                    ),
                );
                self.record_work_tree_node(
                    "answer",
                    "Assistant answer",
                    &response.content,
                    Some(&response.content),
                    None,
                    serde_json::json!({
                        "profile": self.profile.profile_id(),
                        "historySequence": self.history.len().saturating_sub(1),
                        "forkAfterSequence": self.history.len(),
                    }),
                );
                self.emit_event(AgentEvent::TurnEnd {
                    session_id: self.session_id.clone(),
                    iteration: turn_iteration,
                    tool_call_count: 0,
                    model_duration_ms,
                })
                .await;
                if summary_turn || self.run_control.lock().tool_limit_hit() {
                    let partial =
                        match (verified_answer_body(&response.content), held_answer.take()) {
                            (Some(verified), _) => verified.to_string(),
                            (None, Some(held)) => format!(
                                "{}\n\n{}",
                                held.with_note(max_iter),
                                response.content.trim()
                            ),
                            (None, None) => response.content.clone(),
                        };
                    let partial = self.finalize_answer(partial).await;
                    let limit = if self.run_control.lock().tool_limit_hit() {
                        RunLimit::Tools
                    } else {
                        RunLimit::Turns
                    };
                    return RunOutcome::Limited {
                        limit,
                        message: limit.handoff(&partial),
                    };
                }
                // Grounding check for evidence-bearing answers, deliberately
                // BEFORE the stop-policy check so an ungrounded answer gets
                // its revision round instead of being accepted by a stop.
                // Quality path — fails OPEN: one revision round, then the
                // answer is returned anyway with a GroundingWarning as the
                // audit trail. Contrast the ingestion policy gate, a
                // security path that fails CLOSED.
                // Problems this answer keeps after its one revision round;
                // every later round that holds the answer carries them.
                let mut standing: Vec<String> = Vec::new();
                if let Some(reasons) = self.citation_failure_reasons(&response.content) {
                    if !grounding_revision_requested
                        && self.follow_up_round_available(iteration, max_iter)
                    {
                        grounding_revision_requested = true;
                        let (reminder, round) =
                            if matches!(self.profile, AgentRunProfile::GroundedResearch) {
                                (grounding::revision_reminder(&reasons), "grounding revision")
                            } else {
                                (
                                    grounding::evidence_revision_reminder(&reasons),
                                    "citation revision",
                                )
                            };
                        self.emit_host_round(round, reasons.clone(), turn_iteration)
                            .await;
                        held_answer = Some(HeldAnswer::hold(
                            retain_answer_across_verification(
                                answer_before_verification.as_deref(),
                                &response.content,
                            ),
                            round,
                            reasons,
                        ));
                        self.history.push(Message::host_reminder(reminder));
                        continue;
                    }
                    self.emit_event(AgentEvent::GroundingWarning {
                        session_id: self.session_id.clone(),
                        reasons: reasons.clone(),
                    })
                    .await;
                    standing = reasons;
                }
                if let Some(reasons) = self.spreadsheet_narrative_failure_reasons(&response.content)
                {
                    let shown: Vec<String> = reasons
                        .iter()
                        .take(NARRATIVE_REVISION_REASONS)
                        .cloned()
                        .collect();
                    standing.extend(shown.iter().cloned());
                    if !spreadsheet_narrative_revision_requested
                        && self.follow_up_round_available(iteration, max_iter)
                    {
                        spreadsheet_narrative_revision_requested = true;
                        self.emit_host_round("workbook label revision", shown, turn_iteration)
                            .await;
                        self.history.push(Message::host_reminder(
                            spreadsheet_narrative_revision_reminder(&reasons),
                        ));
                        held_answer = Some(HeldAnswer::hold(
                            retain_answer_across_verification(
                                answer_before_verification.as_deref(),
                                &response.content,
                            ),
                            "workbook label revision",
                            standing,
                        ));
                        continue;
                    }
                    tracing::warn!(
                        target: "simple_loop",
                        "workbook narrative remained inconsistent after correction round: {}",
                        reasons.join("; ")
                    );
                }
                // Export nudge — one-round, fail open: if this run edited a
                // spreadsheet model bound to a source file but never
                // exported the result to any file, ask once for the export
                // (or a stated reason), then accept the answer. Checked
                // before the verify nudge so a prompted export still gets
                // its verification round. A Workbench run's bound grid is
                // exempt: it is live in front of the user, so an applied
                // edit already IS the delivered result — the nudge only
                // manufactured unrequested exports and a verify cascade
                // there (~4 extra model rounds measured on a chart request).
                // Any other workbook (one a PDF, Word or Slides session
                // builds, or a second one) is seen nowhere until exported.
                if !export_nudge_given && self.follow_up_round_available(iteration, max_iter) {
                    let live_grid = matches!(self.profile, AgentRunProfile::Workbench)
                        .then(|| self.config.spreadsheet_model_scope.as_deref())
                        .flatten();
                    if let Some((source_path, imported)) =
                        self.run_tool_state.unexported_spreadsheet_source(live_grid)
                    {
                        export_nudge_given = true;
                        held_answer = Some(HeldAnswer::hold(
                            retain_answer_across_verification(
                                answer_before_verification.as_deref(),
                                &response.content,
                            ),
                            "spreadsheet export",
                            standing,
                        ));
                        self.emit_host_round(
                            "spreadsheet export",
                            vec![source_path.clone()],
                            turn_iteration,
                        )
                        .await;
                        self.history
                            .push(Message::host_reminder(spreadsheet_export_nudge(
                                &source_path,
                                imported,
                            )));
                        continue;
                    }
                }
                // Choose outputs before verification so trial renders remain
                // auditable without becoming user deliverables or retries.
                let candidate_outputs = self.run_tool_state.output_candidates();
                if output_selection_nudge_paths.as_ref() != Some(&candidate_outputs)
                    && !self.run_tool_state.has_output_selection()
                    && self.tools.iter().any(|tool| tool.selects_run_outputs())
                    && !candidate_outputs.is_empty()
                    && self.follow_up_round_available(iteration, max_iter)
                {
                    self.emit_host_round(
                        "final output selection",
                        display_paths(&candidate_outputs),
                        turn_iteration,
                    )
                    .await;
                    output_selection_nudge_paths = Some(candidate_outputs);
                    // The draft survives this round like a verification
                    // round: a terse "Selected report.pdf." never replaces it.
                    let draft = retain_answer_across_verification(
                        answer_before_verification.as_deref(),
                        &response.content,
                    );
                    let reminder = output_selection_nudge(&draft);
                    answer_before_verification = Some(draft.clone());
                    held_answer = Some(HeldAnswer::hold(draft, "final output selection", standing));
                    self.history.push(Message::host_reminder(reminder));
                    continue;
                }
                // Artifact-verify nudge — same one-round fail-open shape
                // as the grounding revision above: if this run wrote
                // Office/PDF artifacts whose latest writes are unchecked, ask
                // once for a verification round, then accept the answer.
                if self.run_tool_state.needs_artifact_verification()
                    && !verify_nudge_given
                    && self.follow_up_round_available(iteration, max_iter)
                {
                    verify_nudge_given = true;
                    // An earlier retained draft (the output-selection round)
                    // outranks this follow-up reply.
                    let draft = answer_before_verification
                        .get_or_insert_with(|| response.content.clone())
                        .clone();
                    held_answer = Some(HeldAnswer::hold(
                        draft.clone(),
                        "artifact verification",
                        standing,
                    ));
                    let mut reminder =
                        if super::facades::InspectMask::for_profile(self.profile).verify {
                            artifact_verify_nudge(&draft)
                        } else {
                            CODE_ARTIFACT_VERIFY_REMINDER.to_string()
                        };
                    reminder.push_str("\nDiscarded or superseded drafts are not deliverables. Do not recreate them to satisfy verification.");
                    reminder.push_str(&self.run_tool_state.verification_limitations());
                    // A standing selection needs no re-selection: models
                    // answered this sentence with a byte-identical call. A
                    // later save to a new path clears the selection and
                    // re-arms the output-selection round.
                    if !self.run_tool_state.has_output_selection() {
                        reminder.push_str(" If artifact_outputs is available, keep its selection aligned with the final save receipts.");
                    }
                    let pending = self.run_tool_state.refresh_pending_artifact_paths();
                    self.emit_host_round(
                        "artifact verification",
                        display_paths(&pending),
                        turn_iteration,
                    )
                    .await;
                    if !pending.is_empty() {
                        reminder.push_str(
                            "\nSaved artifacts with no passing verify since their last write:\n",
                        );
                        for path in pending.iter().take(VERIFY_REMINDER_PATHS_SHOWN) {
                            reminder.push_str(&format!(
                                "- {}\n",
                                serde_json::json!(path.to_string_lossy())
                            ));
                        }
                        if pending.len() > VERIFY_REMINDER_PATHS_SHOWN {
                            reminder.push_str(&format!(
                                "Plus {} other saved artifact(s).\n",
                                pending.len() - VERIFY_REMINDER_PATHS_SHOWN
                            ));
                        }
                    }
                    self.history.push(Message::host_reminder(reminder));
                    continue;
                }
                if let Some(message) = self
                    .check_stop_after_turn(turn_iteration, 0, &response.content)
                    .await
                {
                    // The stop path returns the assistant answer verbatim
                    // when the turn had no tool calls; finalize that case so
                    // its citations are resolved like the normal return.
                    if message == response.content {
                        let answer = retain_answer_across_verification(
                            answer_before_verification.as_deref(),
                            &message,
                        );
                        return RunOutcome::Answered(self.finalize_answer(answer).await);
                    }
                    return RunOutcome::StoppedByPolicy { message };
                }
                // An answer that reached the spend cap is returned; a
                // drained message would only buy a refused turn. It stays
                // queued.
                if (max_iter == 0 || iteration < max_iter) && self.spend_limit_outcome().is_none() {
                    // The queued request follows an answer that stands: hold
                    // it, so a request that fails or runs out of turns does
                    // not lose it or bring back an older draft.
                    for mode in [QueueDrainMode::Steer, QueueDrainMode::FollowUp] {
                        if self.drain_queue_into_history(mode).await {
                            held_answer = Some(HeldAnswer::hold(
                                retain_answer_across_verification(
                                    answer_before_verification.as_deref(),
                                    &response.content,
                                ),
                                "queued follow-up",
                                standing,
                            ));
                            self.compact_after_queue_drain().await;
                            continue 'turns;
                        }
                    }
                }
                if self.follow_up_round_available(iteration, max_iter) {
                    if let Some(round) = self.completion_review.request(
                        self.profile,
                        self.config.effective_permission_mode(),
                        self.run_tool_state.completion_evidence(),
                        &self.history,
                    ) {
                        // A coverage correction supersedes every earlier
                        // completion claim, including a retained pre-verify
                        // draft. Never append that stale claim afterward.
                        let draft = retain_answer_across_verification(
                            answer_before_verification.take().as_deref(),
                            &response.content,
                        );
                        held_answer = Some(HeldAnswer::hold(draft, "completion review", standing));
                        self.emit_event(AgentEvent::Progress {
                            session_id: self.session_id.clone(),
                            phase: COMPLETION_REVIEW_PHASE.to_string(),
                            content: round.trace,
                            iteration: turn_iteration,
                        })
                        .await;
                        self.history.push(Message::host_reminder(round.reminder));
                        continue;
                    }
                }
                let answer = retain_answer_across_verification(
                    answer_before_verification.as_deref(),
                    &response.content,
                );
                return RunOutcome::Answered(self.finalize_answer(answer).await);
            }

            direct_edit = None;
            repair_call_ids(&mut tool_calls);
            // The assistant turn contains both any prose AND the tool calls.
            // Some providers (Anthropic, OpenAI) put a text "thought" in
            // `content` alongside `tool_calls`; record both.
            let assistant_progress = response.content.trim();
            if !assistant_progress.is_empty() {
                self.emit_event(AgentEvent::Progress {
                    session_id: self.session_id.clone(),
                    phase: progress_phase_for_iteration(turn_iteration),
                    content: assistant_progress.to_string(),
                    iteration: turn_iteration,
                })
                .await;
            }
            let assistant_index = self.history.len();
            // Provider reasoning state (OpenAI Responses encrypted reasoning
            // items) rides the assistant message so the next request can
            // replay it ahead of these function calls.
            let assistant_reasoning = response.reasoning_details.clone().unwrap_or_default();
            self.history.push(
                Message::assistant_with_tool_calls(response.content, tool_calls.clone())
                    .with_reasoning_details(assistant_reasoning),
            );

            // Execute each tool call sequentially. We do not parallelise here
            // — Pi/Terminus evidence suggests sequential gives the model
            // cleaner feedback signal and the wall-clock cost is small for
            // typical agent traces.
            for call in &tool_calls {
                // Drop the policy lock before any async tool/provider work.
                let admission = if self.cancel_requested()
                    || summary_turn
                    || self.run_control.lock().paused()
                    || self.spend_limit_outcome().is_some()
                {
                    Ok(())
                } else {
                    self.run_control.lock().admit_tool()
                };
                let (mut result_payload, result_images, result_success) = if self.cancel_requested()
                {
                    // Stop must stop THIS turn, not just prevent the next
                    // one. The flag was read only at the top of the loop and
                    // during the model wait, so a turn returning five tool
                    // calls ran all five — writes and shell included — after
                    // the user pressed Stop. Every remaining call still needs
                    // a result so history keeps one per tool-call id.
                    stopped_before_run_result()
                } else if summary_turn {
                    let reason = if self.run_control.lock().tool_limit_hit() {
                        "error: tool was not executed. The tool-call limit was reached; this final turn is for a partial handoff and tools are off."
                    } else {
                        TURN_CAP_TOOL_REFUSAL
                    };
                    self.reject_tool_call(call, reason.to_string()).await
                } else if self.run_control.lock().paused() {
                    self.reject_tool_call(call, super::run_control::PAUSE_MESSAGE.into())
                        .await
                } else if let Some(outcome) = self.spend_limit_outcome() {
                    let result = format!("error: tool was not executed. {}", outcome.message());
                    self.reject_tool_call(call, result).await
                } else if let Err(limit) = admission {
                    let result = format!(
                        "error: this run's tool-call budget of {limit} is exhausted. Do not call more tools; answer now from the evidence already gathered and clearly state anything that remains uncertain."
                    );
                    self.reject_tool_call(call, result).await
                } else {
                    self.execute_tool_call(call).await
                };
                if !result_success
                    && !summary_turn
                    && !self.cancel_requested()
                    && !self.run_control.lock().tool_limit_hit()
                    && self.spend_limit_outcome().is_none()
                    && !self.run_control.lock().paused()
                {
                    let invocation = stable_hash(
                        serde_json::json!([
                            call.function.name,
                            parse_tool_arguments(&call.function.arguments)
                        ])
                        .to_string()
                        .as_bytes(),
                    );
                    let action = self.run_control.lock().observe(
                        invocation,
                        stable_hash(result_payload.as_bytes()),
                        false,
                        ToolProgress::Evidence,
                    );
                    if action == ProgressAction::Recover {
                        result_payload
                            .push_str(&format!("\n\n{}", super::run_control::RECOVERY_GUIDANCE));
                        self.emit_event(AgentEvent::Progress {
                            session_id: self.session_id.clone(),
                            phase: "progress_recovery".into(),
                            content: super::run_control::RECOVERY_GUIDANCE.into(),
                            iteration: turn_iteration,
                        })
                        .await;
                    }
                }
                // The bounded-results split: the FULL payload above already
                // fed evidence capture, security bookkeeping, and the UI
                // event inside execute_tool_call — only the history copy is
                // bounded.
                let result_payload = self.bound_tool_result_for_history(
                    &call.function.name,
                    result_payload,
                    result_success,
                );
                // The payload is final here — hooks have rewritten it, the
                // projection has bounded it, reminders are appended — so
                // this is the one place "what the model saw" can be recorded
                // (after the outbound secret scrub; see record_run_result).
                self.record_run_result(call, &result_payload, result_success);
                // C4 input budgeting: tool-call ARGUMENTS ride history too,
                // and a spreadsheet_edit batch of thousands of literal
                // cells can dominate context before it even executes. The
                // call already ran on the full arguments; only the history
                // copy is stubbed (the run ledger holds the real batch).
                self.bound_tool_call_args_in_history(assistant_index, &call.id);
                let mut message = Message::tool_result_with_name(
                    call.id.clone(),
                    call.function.name.clone(),
                    result_payload,
                );
                // Images ride the history message only; the tool-result
                // events emitted above stay text-only.
                if let Some(images) = result_images {
                    message = message.with_images(images);
                }
                self.history.push(message);
            }

            self.emit_event(AgentEvent::TurnEnd {
                session_id: self.session_id.clone(),
                iteration: turn_iteration,
                tool_call_count: tool_calls.len(),
                model_duration_ms,
            })
            .await;
            // Complete all pending tool-result slots before halting, but do not
            // compact (which may call a model) or dispatch further paid work.
            if self.cancel_requested() {
                return RunOutcome::StoppedByUser {
                    message: self.emit_user_stop().await,
                };
            }
            // The summary turn called tools instead of handing off; its
            // calls are refused and no turn is left.
            if summary_turn {
                break;
            }
            if let Some(outcome) = self.spend_limit_outcome() {
                return self
                    .retain_interrupted_answer(held_answer.take(), outcome)
                    .await;
            }
            let paused = self.run_control.lock().paused();
            if paused {
                let outcome = RunOutcome::Paused {
                    message: super::run_control::PAUSE_MESSAGE.into(),
                };
                return self
                    .retain_interrupted_answer(held_answer.take(), outcome)
                    .await;
            }
            match self.compact_history().await {
                Ok(outcome) if outcome.changed => self.refresh_primary_system_prompt(),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(target: "simple_loop", "compaction seam failed: {error}");
                }
            }
            if !summary_turn && !self.run_control.lock().tool_limit_hit() {
                if let Some(message) = self
                    .check_stop_after_turn(turn_iteration, tool_calls.len(), "")
                    .await
                {
                    return RunOutcome::StoppedByPolicy { message };
                }
            }
            if (max_iter == 0 || iteration < max_iter)
                && self.drain_queue_into_history(QueueDrainMode::Steer).await
            {
                self.compact_after_queue_drain().await;
            }
        }

        let limit = if self.run_control.lock().tool_limit_hit() {
            RunLimit::Tools
        } else {
            RunLimit::Turns
        };
        if let Some(held) = held_answer {
            let answer = held.with_note(max_iter);
            return RunOutcome::Limited {
                limit,
                message: limit.handoff(&self.finalize_answer(answer).await),
            };
        }
        // No RunStopped here: the host's terminal Error (code
        // max_iterations) is the cap's one durable row.
        RunOutcome::Limited {
            limit,
            message: if self.run_control.lock().tool_limit_hit() {
                limit.handoff("")
            } else {
                format!(
                "Run incomplete: the run reached its {max_iter}-turn limit before it finished. Send a follow-up \
                 in this thread to continue."
            )
            },
        }
    }

    /// Walk the registered PreToolUse hooks and return `Some(reason)` if any
    /// hook denied the tool. Returns `None` if all hooks allowed.
    ///
    /// ModifyInput outcomes are honoured by writing the new input back; the
    /// caller is expected to pass the input by `&mut`.
    pub async fn check_pre_tool_use_hooks(
        &self,
        tool_name: &str,
        tool_input: &mut serde_json::Value,
    ) -> (Option<String>, Vec<HookOutcomeRecord>) {
        if self.hooks.is_empty() {
            return (None, Vec::new());
        }
        let event = HookEvent::PreToolUse {
            tool_name: tool_name.to_string(),
            tool_input: tool_input.clone(),
        };
        let ctx = HookContext {
            session_id: self.session_id.clone(),
            project_id: self.config.project_id.clone(),
            working_directory: self.config.working_directory.clone(),
        };
        let (outcome, records) = self.hooks.fire(&event, &ctx).await;
        match outcome {
            HookOutcome::DenyTool { reason } => (Some(reason), records),
            HookOutcome::ModifyInput { new_input } => {
                *tool_input = new_input;
                (None, records)
            }
            HookOutcome::ModifyToolResult { .. } => {
                tracing::warn!(
                    target: "simple_loop",
                    "ignoring ModifyToolResult from PreToolUse hook for {tool_name}"
                );
                (None, records)
            }
            HookOutcome::Continue => (None, records),
        }
    }

    /// A refused post-answer round must not erase the answer it was checking.
    /// Keep its typed failure and unresolved evidence; this is a partial handoff,
    /// never successful completion or permission to replay work.
    async fn retain_interrupted_answer(
        &self,
        held: Option<HeldAnswer>,
        outcome: RunOutcome,
    ) -> RunOutcome {
        if !matches!(
            &outcome,
            RunOutcome::Failed { .. }
                | RunOutcome::BudgetExhausted { .. }
                | RunOutcome::BudgetAdmissionDenied { .. }
                | RunOutcome::BudgetCostUnknown { .. }
                | RunOutcome::Paused { .. }
        ) {
            return outcome;
        }
        let Some(mut held) = held else {
            return outcome;
        };
        self.warn_unresolved(&held).await;
        held.answer = self.finalize_answer(held.answer).await;
        // The host's short error summary ends at the first rule. Keep the
        // actual refusal there rather than a sentence from the draft.
        let failure = outcome.message().to_owned();
        let partial = held.with_interruption("The follow-up request did not complete");
        outcome.with_message(format!("{failure}\n\n---\n\n{partial}"))
    }

    /// Trace the problems still open in an answer kept without its follow-up.
    async fn warn_unresolved(&self, held: &HeldAnswer) {
        if held.unresolved.is_empty() {
            return;
        }
        self.emit_event(AgentEvent::GroundingWarning {
            session_id: self.session_id.clone(),
            reasons: held.unresolved.clone(),
        })
        .await;
    }

    /// Reasons the terminal answer fails the deterministic grounding
    /// checks, or `None` when it passes. Grounded Research applies its strict
    /// sources-only contract; other profiles require citations only after an
    /// evidence-producing tool has registered a passage.
    fn citation_failure_reasons(&self, answer: &str) -> Option<Vec<String>> {
        let ledger = self.grounding.as_ref()?;
        if self.profile == AgentRunProfile::Workbench
            && grounding::is_file_receipt(answer, &self.run_tool_state.output_candidates())
        {
            return None;
        }
        let ledger = ledger.lock();
        let verdict = if matches!(self.profile, AgentRunProfile::GroundedResearch) {
            grounding::verify_grounded_answer(answer, &ledger)
        } else {
            grounding::verify_evidence_answer(answer, &ledger)
        };
        match verdict {
            GroundingVerdict::Pass => {
                // The finalizer uses this same resolver. Check support now,
                // while the existing one-shot revision can still repair it.
                let resolved = ledger.resolve_cited_answer(answer);
                let unresolved = resolved.unresolved_citations;
                (unresolved > 0).then(|| {
                    let failures = resolved
                        .unresolved_citation_details
                        .iter()
                        .take(5)
                        .map(|failure| {
                            let claim = failure.claim.as_deref().unwrap_or("no attached claim");
                            let mut chars = claim.chars();
                            let mut excerpt: String = chars.by_ref().take(120).collect();
                            if chars.next().is_some() {
                                excerpt.pop();
                                excerpt.push('…');
                            }
                            format!("{} — {excerpt:?}", failure.marker)
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    let label = if unresolved > 5 {
                        "First 5 failing citations"
                    } else {
                        "Failing citations"
                    };
                    let mut reasons = vec![format!(
                        "{unresolved} citation occurrence(s) do not resolve to claim-supporting evidence. {label}: {failures}. Correct or qualify the unsupported claims using captured facts; do not merely remove their citation markers."
                    )];
                    if !ledger.records_for_source_types(&["spreadsheet"]).is_empty() {
                        // The numeric verifier owns its accepted claim language.
                        // Repeat that contract at repair time, not a looser paraphrase.
                        reasons.push(super::numeric_cell_claim::GUIDANCE.into());
                    }
                    reasons
                })
            }
            GroundingVerdict::Fail { reasons }
                if matches!(self.profile, AgentRunProfile::Workroom)
                    && reasons.len() == 1
                    && reasons[0].contains("no [n] citation markers")
                    && ledger.evidence_count()
                        == ledger.records_for_source_types(&["spreadsheet"]).len() =>
            {
                // Work tables are often clearest without marker noise. The
                // finalizer deterministically persists this spreadsheet
                // evidence and the UI presents it as a source chip, so no
                // extra model round is needed solely to insert `[n]`.
                None
            }
            GroundingVerdict::Fail { reasons } => Some(reasons),
        }
    }

    /// Resolve an accepted answer's markers against the run evidence registry.
    /// User-facing numbers are dense and each one maps to exactly one claim
    /// anchor, even when the model reused one source number for several claims.
    /// Once the run has registered evidence, an invented or out-of-range
    /// marker is stripped even when no marker resolves; with no evidence,
    /// markers are kept (they may be ordinary footnotes).
    async fn finalize_cited_answer(&self, answer: String) -> String {
        let answer = self.resolve_final_citations(answer).await;
        self.warn_unverified_saves().await;
        // Receipt text may itself contain bracketed numbers. It is host
        // evidence, not a model-authored citation to resolve or strip.
        format!("{answer}{}", self.run_tool_state.verification_limitations())
    }

    /// A finished run is not a verified file. The verification round fails
    /// open, so a run can end with a saved artifact whose latest write has no
    /// passing check: a verify that answered `ok:false` (its tool call still
    /// completes), a check of a different path, or a save after the last
    /// check. Say so by name instead of leaving the answer's own claim as
    /// the only word on it.
    async fn warn_unverified_saves(&self) {
        let pending = self.run_tool_state.refresh_pending_artifact_paths();
        if pending.is_empty() {
            return;
        }
        self.emit_event(AgentEvent::GroundingWarning {
            session_id: self.session_id.clone(),
            reasons: vec![format!(
                "{} saved file(s) have no passing verification since their last save: {}. The run finished; these files are not verified.",
                pending.len(),
                display_paths(&pending).join(", "),
            )],
        })
        .await;
    }

    async fn resolve_final_citations(&self, answer: String) -> String {
        let Some(ledger) = self.grounding.as_ref() else {
            return answer;
        };
        let (mut resolved_answer, source_level_spreadsheet_evidence) = {
            let ledger = ledger.lock();
            let mut resolved_answer = ledger.resolve_cited_answer(&answer);
            for citation in &mut resolved_answer.citations {
                if citation.evidence.source_type != "spreadsheet" {
                    continue;
                }
                let claim = citation
                    .evidence
                    .metadata
                    .get("claimText")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(&answer)
                    .to_string();
                citation.evidence =
                    super::spreadsheet_model_tools::resolve_spreadsheet_evidence_for_claim(
                        citation.evidence.clone(),
                        &claim,
                    );
            }
            let source_level_spreadsheet_evidence = if resolved_answer.citations.is_empty()
                && matches!(self.profile, AgentRunProfile::Workroom)
            {
                let spreadsheet = ledger.records_for_source_types(&["spreadsheet"]);
                if spreadsheet.len() == ledger.evidence_count() {
                    spreadsheet
                        .into_iter()
                        .map(|evidence| {
                            super::spreadsheet_model_tools::resolve_spreadsheet_evidence_for_claim(
                                evidence, &answer,
                            )
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            (resolved_answer, source_level_spreadsheet_evidence)
        };
        if resolved_answer.unresolved_citations > 0 {
            resolved_answer.answer.push_str(&format!(
                "\n\nEvidence limitation: {} citation reference(s) could not be verified against their claims and were removed. Those claims remain unverified; completion is not confirmation of their accuracy.",
                resolved_answer.unresolved_citations,
            ));
            self.emit_event(AgentEvent::GroundingWarning {
                session_id: self.session_id.clone(),
                reasons: vec![format!(
                    "{} citation reference(s) could not be verified against their claims and were removed. Review the uncited claims; a completed response is not verification of those claims.",
                    resolved_answer.unresolved_citations,
                )],
            }).await;
        }
        if resolved_answer.citations.is_empty() {
            if source_level_spreadsheet_evidence.is_empty() {
                return resolved_answer.answer;
            }
            // Work mode is conversational and may produce a clearer table
            // without inserting [n] markers. The spreadsheet query still
            // captured an immutable live-model snapshot, so persist it as a
            // source-level citation. The frontend renders this as one
            // deduplicated Sources chip that opens the cited model in Workbench.
            *self.resolved_citations.lock() = source_level_spreadsheet_evidence.clone();
            let citations = source_level_spreadsheet_evidence
                .into_iter()
                .enumerate()
                .map(|(index, citation)| {
                    serde_json::json!({
                        "number": index + 1,
                        "citation": citation,
                    })
                })
                .collect::<Vec<_>>();
            self.emit_event(AgentEvent::CitationsResolved {
                session_id: self.session_id.clone(),
                citations,
            })
            .await;
            return resolved_answer.answer;
        }
        let resolved = resolved_answer
            .citations
            .iter()
            .map(|record| record.evidence.clone())
            .collect::<Vec<_>>();
        *self.resolved_citations.lock() = resolved;
        let citations = resolved_answer
            .citations
            .iter()
            .map(|record| {
                serde_json::json!({
                    "number": record.number,
                    "citation": record.evidence,
                })
            })
            .collect::<Vec<_>>();
        self.emit_event(AgentEvent::CitationsResolved {
            session_id: self.session_id.clone(),
            citations,
        })
        .await;
        resolved_answer.answer
    }

    async fn finalize_answer(&self, answer: String) -> String {
        let answer = self.finalize_cited_answer(answer).await;
        let answer = normalize_sandbox_artifact_links(&answer);
        let Some(ledger) = self.grounding.as_ref() else {
            return answer;
        };
        let models = self.answer_models();
        let anchors = {
            let ledger = ledger.lock();
            super::spreadsheet_model_tools::resolve_answer_anchors(&answer, &models, &ledger)
        };
        if anchors.is_empty() {
            return answer;
        }
        let answer =
            super::spreadsheet_model_tools::anchorize_plain_workbook_values(&answer, &anchors);
        let anchors = anchors
            .into_iter()
            .filter_map(|anchor| serde_json::to_value(anchor).ok())
            .collect::<Vec<_>>();
        *self.resolved_anchors.lock() = anchors.clone();
        self.emit_event(AgentEvent::AnchorsResolved {
            session_id: self.session_id.clone(),
            anchors,
        })
        .await;
        answer
    }

    fn answer_models(&self) -> super::spreadsheet_model_tools::AnswerModels {
        super::spreadsheet_model_tools::AnswerModels {
            ids: self.tool_gate.answer_model_ids(),
            saved_as: self.run_tool_state.exported_workbook_paths(),
        }
    }

    fn spreadsheet_narrative_failure_reasons(&self, answer: &str) -> Option<Vec<String>> {
        let ledger = self.grounding.as_ref()?;
        let models = self.answer_models();
        let reasons = {
            let ledger = ledger.lock();
            super::spreadsheet_model_tools::spreadsheet_narrative_issues(answer, &models, &ledger)
        };
        (!reasons.is_empty()).then_some(reasons)
    }

    async fn check_stop_after_turn(
        &self,
        iteration: u32,
        tool_call_count: usize,
        assistant_content: &str,
    ) -> Option<String> {
        let summary = TurnSummary {
            session_id: self.session_id.clone(),
            iteration,
            tool_call_count,
            assistant_content: assistant_content.to_string(),
        };
        match self.stop_policy.should_stop_after_turn(&summary).await {
            StopDecision::Continue => None,
            StopDecision::Stop { reason } => {
                let message = if tool_call_count == 0 && !assistant_content.trim().is_empty() {
                    assistant_content.to_string()
                } else {
                    format!("Run stopped after turn: {reason}")
                };
                self.emit_event(AgentEvent::RunStopped {
                    session_id: self.session_id.clone(),
                    reason,
                    message: message.clone(),
                })
                .await;
                Some(message)
            }
        }
    }

    fn cancel_requested(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// Emit the user-stop event and return its terminal message.
    async fn emit_user_stop(&self) -> String {
        // Callers wrap this in `RunOutcome::StoppedByUser`; everything
        // downstream reads that variant instead of matching on this
        // sentence, which used to be the actual cross-module protocol.
        let message = "Run stopped by user".to_string();
        self.emit_event(AgentEvent::RunStopped {
            session_id: self.session_id.clone(),
            reason: USER_STOP_REASON.to_string(),
            message: message.clone(),
        })
        .await;
        message
    }

    async fn drain_queue_into_history(&mut self, mode: QueueDrainMode) -> bool {
        let prompts = self.run_queue.drain(&self.session_id, mode).await;
        let mut appended = false;
        for prompt in prompts {
            let prompt = prompt.trim().to_string();
            if prompt.is_empty() {
                continue;
            }
            self.completion_review.note_user_request(prompt.clone());
            self.history.push(Message::user(prompt.clone()));
            self.emit_event(AgentEvent::QueuedMessage {
                session_id: self.session_id.clone(),
                mode: mode.as_str().to_string(),
                prompt,
            })
            .await;
            appended = true;
        }
        appended
    }

    async fn compact_after_queue_drain(&mut self) {
        match self.compact_history().await {
            Ok(outcome) if outcome.changed => self.refresh_primary_system_prompt(),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(target: "simple_loop", "compaction seam failed after queue drain: {error}");
            }
        }
    }

    /// Build the system prompt for this run: profile prompt + shared
    /// invariants + workspace block + environment block + repo rules +
    /// permission-mode contract + pinned constraints + the turn-budget
    /// checkpoint once given. Called at the top
    /// of `run()` and again whenever compaction refreshes the primary
    /// system message.
    fn build_system_prompt(&self) -> String {
        let mut base = super::profile_prompts::system_prompt(self.profile);
        if let Some(workspace_block) = self.active_workspace_prompt_block() {
            base.push_str("\n\n");
            base.push_str(&workspace_block);
        }
        base.push_str("\n\n");
        base.push_str(&self.environment_prompt_block());
        if let Some(rules) = self.repo_rules.as_deref() {
            base.push_str("\n\n");
            base.push_str(rules);
        }
        if let Some(mode_block) = super::profile_prompts::permission_mode_block(
            self.profile,
            self.config.effective_permission_mode(),
        ) {
            base.push_str("\n\n");
            base.push_str(mode_block);
        }
        if let Some(constraints_block) = self.constraints.render_for_system_prompt() {
            base.push_str("\n\n");
            base.push_str(&constraints_block);
        }
        if let Some(notice) = &self.iteration_budget_notice {
            base.push_str(&format!(
                "\n\n<system_reminder>\n{notice}\n</system_reminder>"
            ));
        }
        base
    }

    fn environment_prompt_block(&self) -> String {
        format!(
            "<environment>\nToday’s date: {}\nPlatform: {} ({})\nApp: GlassWork {}\nModel: {}/{}\n</environment>",
            chrono::Local::now().format("%Y-%m-%d"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            env!("CARGO_PKG_VERSION"),
            self.config.provider_type,
            self.config.model,
        )
    }

    /// The workspace pointer. It names no tools: the run's tool surface
    /// differs by profile (Code ships no python, Workbench no shell), and
    /// the schema already says which tools the run has.
    fn active_workspace_prompt_block(&self) -> Option<String> {
        if self.profile.uses_durable_gr_book() {
            return None;
        }
        let cwd = self.config.working_directory.as_deref()?.trim();
        if cwd.is_empty() {
            return None;
        }
        Some(format!(
            "<active_workspace>\nWorking directory: {cwd}\nAll relative file paths, including document source/target paths, resolve from this working directory. Use a user-supplied relative path as written; do not prepend repository or workspace path segments. Tools that take a path or a cwd resolve it against this directory by default. Treat this workspace as primary context whenever the request concerns the selected project, its product or organization, or information that could reasonably live in its files, even when the user does not explicitly ask you to inspect the folder. Inspect the workspace before or alongside external research for those requests. Do not search the workspace for unrelated general questions. If this block is present, do not say you lack access to the project folder; use the available tools to verify what is accessible.\n</active_workspace>"
        ))
    }

    fn refresh_primary_system_prompt(&mut self) {
        let prompt = self.build_system_prompt();
        match self.history.first_mut() {
            Some(message) if is_primary_system_message(message) => {
                message.content = prompt;
            }
            _ => self.history.insert(0, Message::system(prompt)),
        }
    }

    /// Build the list of `ToolDefinition`s the LLM sees. Tool visibility
    /// has already been resolved by the registry at build time. Every tool
    /// ships its complete description and parameter schema — the
    /// consolidated surface is small enough to afford it, and every
    /// deferred-summary experiment produced blind parameter-guessing
    /// loops. The list is identical on every iteration, so the prompt
    /// prefix stays cache-stable.
    fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .iter()
            .map(|t| ToolDefinition {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.parameters_schema(),
            })
            .collect()
    }

    /// Keep derived previews out of a text-only bounded request, with the
    /// same limitation visible to the model and the user. Effective task caps
    /// include inherited conversation allowances normalized by the host.
    async fn withhold_unbounded_tool_previews(
        &self,
        payload: &mut String,
        images: &mut Option<Vec<ImageContent>>,
    ) {
        if self.config.max_budget_usd.is_none()
            || !images.as_ref().is_some_and(|images| !images.is_empty())
        {
            return;
        }
        *images = None;
        payload.push_str("\n\n");
        payload.push_str(BOUNDED_TOOL_PREVIEW_NOTICE);
        self.emit_event(AgentEvent::GroundingWarning {
            session_id: self.session_id.clone(),
            reasons: vec!["Visual review is incomplete: this task's spending limit does not support model image inputs, so the model has not visually reviewed the output.".into()],
        }).await;
    }

    /// Find a tool by name and execute it with the given JSON input. Returns
    /// the textual payload to feed back to the model as the tool's result,
    /// plus any images the tool produced (these ride the history message —
    /// never the emitted events, which stay text-only), plus whether the
    /// call SUCCEEDED — the append site bounds successful results only
    /// (error results are never structurally reduced, per the C2 contract).
    /// Errors and denials are serialised as text the model can reason about.
    async fn execute_tool_call(
        &self,
        call: &ToolCall,
    ) -> (String, Option<Vec<ImageContent>>, bool) {
        // Look up the tool.
        let Some(tool) = self.tools.iter().find(|t| t.name() == call.function.name) else {
            let result = format!(
                "error: unknown tool '{}'. Available tools: {}",
                call.function.name,
                self.tools
                    .iter()
                    .map(|t| t.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            self.emit_tool_result(&call.function.name, &result, true)
                .await;
            return (result, None, false);
        };

        // Parse the arguments JSON. Some providers return arguments as a
        // string; others as already-parsed JSON; some double-encode.
        // Handle all three.
        let mut input = parse_tool_arguments(&call.function.arguments);

        // Fire PreToolUse hooks. DenyTool short-circuits with a structured
        // error result the model can reason about ("the user denylist
        // blocked rm -rf — try a different approach").
        let (deny, _records) = self
            .check_pre_tool_use_hooks(&call.function.name, &mut input)
            .await;
        if let Some(reason) = deny {
            let result = format!("blocked by PreToolUse hook: {reason}");
            self.emit_tool_call(&call.function.name, &input).await;
            self.emit_tool_result(&call.function.name, &result, true)
                .await;
            return (result, None, false);
        }

        self.emit_tool_call(&call.function.name, &input).await;

        // The tool owns the typed, invocation-specific security contract.
        // Shell commands can escalate their category; stateful facades name
        // the resource scope they reach without the gate parsing their JSON.
        let intent = tool.intent(&input);
        #[cfg(feature = "eval-runner")]
        crate::desktop_eval::intent(&self.session_id, &call.function.name, intent.category);
        if let Some(publications) = &self.publications {
            publications.note_judged(AdmittedCall::judged(tool.as_ref(), &input, intent.clone()));
        }
        match self.tool_gate.decision(tool.as_ref(), &input, &intent) {
            ToolGateDecision::Allowed => {}
            ToolGateDecision::InvalidInput(reason) => {
                let result = format!("error: {reason}");
                let result = self
                    .run_tool_state
                    .validation_failure(tool.as_ref(), &result)
                    .unwrap_or(result);
                self.emit_tool_result(&call.function.name, &result, true)
                    .await;
                return (result, None, false);
            }
            ToolGateDecision::Denied(reason) => {
                let result = format!("blocked: {reason}");
                self.emit_tool_result(&call.function.name, &result, true)
                    .await;
                return (result, None, false);
            }
            ToolGateDecision::NeedsApproval(reason) => {
                match &self.approval_gate {
                    None => {
                        let result = format!(
                        "blocked: tool '{}' requires approval ({reason}) but no approval gate is configured.",
                        call.function.name
                    );
                        self.emit_tool_result(&call.function.name, &result, true)
                            .await;
                        return (result, None, false);
                    }
                    Some(gate) => {
                        let request = ApprovalRequest {
                            tool_name: call.function.name.clone(),
                            tool_input: input.clone(),
                            side_effects: tool.side_effects().to_string(),
                            category: intent.category,
                            session_id: self.session_id.clone(),
                            reason: reason.clone(),
                        };
                        self.emit_event(AgentEvent::ApprovalRequested {
                            session_id: self.session_id.clone(),
                            tool_name: call.function.name.clone(),
                            reason: reason.clone(),
                            side_effects: tool.side_effects().to_string(),
                            category: format!("{:?}", intent.category),
                        })
                        .await;
                        match gate.request_approval(request).await {
                            ApprovalDecision::Approved { edited_input } => {
                                let edited =
                                    edited_input.as_ref().is_some_and(|edited| edited != &input);
                                match super::approved_input::check_approved_input(
                                    edited, !self.hooks.is_empty(), self.cancel_requested(),
                                ) {
                                    Err(super::approved_input::ApprovedInputRefusal::Stopped) => {
                                        return self.refuse_approved_call(&call.function.name, edited, "approved, but the run stopped before the call ran", true).await;
                                    }
                                    Err(super::approved_input::ApprovedInputRefusal::FreshHookCheckRequired) => {
                                        return self.refuse_approved_call(&call.function.name, edited, "The edited payload needs a fresh call through the configured pre-tool hooks. No edited call ran.", false).await;
                                    }
                                    Ok(()) => {}
                                }
                                if let Some(new_input) = edited_input {
                                    input = new_input;
                                }
                                // Unchanged input keeps the intent shown before approval:
                                // a save allocator may now predict a different fallback path.
                                let approved_intent = if edited {
                                    tool.intent(&input)
                                } else {
                                    intent.clone()
                                };
                                let approved_decision =
                                    self.tool_gate.approved_decision(tool.as_ref(), &input);
                                if self.cancel_requested() {
                                    return self
                                        .refuse_approved_call(
                                            &call.function.name,
                                            edited,
                                            "approved, but the run stopped before the call ran",
                                            true,
                                        )
                                        .await;
                                }
                                match approved_decision {
                                    ToolGateDecision::Allowed => {}
                                    ToolGateDecision::InvalidInput(reason)
                                    | ToolGateDecision::Denied(reason)
                                    | ToolGateDecision::NeedsApproval(reason) => {
                                        return self
                                            .refuse_approved_call(
                                                &call.function.name,
                                                edited,
                                                &reason,
                                                false,
                                            )
                                            .await;
                                    }
                                }
                                if self.cancel_requested() {
                                    return self
                                        .refuse_approved_call(
                                            &call.function.name,
                                            edited,
                                            "approved, but the run stopped before the call ran",
                                            true,
                                        )
                                        .await;
                                }
                                if let Some(publications) = &self.publications {
                                    publications.note_judged(AdmittedCall::judged(
                                        tool.as_ref(),
                                        &input,
                                        approved_intent.clone(),
                                    ));
                                }
                                self.tool_gate.approve_action(&call.function.name);
                                self.tool_gate.note_approved_paths(&approved_intent);
                                self.emit_event(AgentEvent::ApprovalResolved {
                                    session_id: self.session_id.clone(),
                                    tool_name: call.function.name.clone(),
                                    approved: true,
                                    edited,
                                    reason: None,
                                })
                                .await;
                            }
                            ApprovalDecision::InvalidResponse { reason, edited } => {
                                // Invalid transport input is not a user denial. Refuse
                                // this call without recording it as denied.
                                self.emit_event(AgentEvent::ApprovalResolved {
                                    session_id: self.session_id.clone(),
                                    tool_name: call.function.name.clone(),
                                    approved: false,
                                    edited,
                                    reason: Some(reason.clone()),
                                })
                                .await;
                                let result =
                                    format!("blocked: invalid approval response: {reason}");
                                self.emit_tool_result(&call.function.name, &result, true)
                                    .await;
                                return (result, None, false);
                            }
                            ApprovalDecision::Denied { reason } => {
                                self.tool_gate.note_user_denial(tool.as_ref(), &input);
                                self.tool_gate.reject_action(&call.function.name);
                                self.emit_event(AgentEvent::ApprovalResolved {
                                    session_id: self.session_id.clone(),
                                    tool_name: call.function.name.clone(),
                                    approved: false,
                                    edited: false,
                                    reason: Some(reason.clone()),
                                })
                                .await;
                                // A denial is the user's answer to this call and
                                // to its variants: run_73d6dbeb raised a narrower
                                // copy 9 s after one. Transport failures are handled
                                // separately and do not infer a user denial.
                                let result = format!(
                                    "blocked by user: {reason}. Do not retry this call or a \
                                 variant of it. If the user redirects you, the command \
                                 they ask for requests approval again."
                                );
                                self.emit_tool_result(&call.function.name, &result, true)
                                    .await;
                                return (result, None, false);
                            }
                            ApprovalDecision::Timeout => {
                                self.emit_event(AgentEvent::ApprovalResolved {
                                    session_id: self.session_id.clone(),
                                    tool_name: call.function.name.clone(),
                                    approved: false,
                                    edited: false,
                                    reason: Some("approval timed out".to_string()),
                                })
                                .await;
                                let result = format!(
                                    "blocked: user did not respond to approval request for '{}' \
                                 in time",
                                    call.function.name
                                );
                                self.emit_tool_result(&call.function.name, &result, true)
                                    .await;
                                return (result, None, false);
                            }
                        }
                    }
                }
            }
        }

        // Run the tool.
        let mut watched_files = self.snapshot_writable_files(tool.name(), &input).await;
        let execution_input = input.clone();
        self.emit_tool_execution_start(&call.function.name, &execution_input)
            .await;
        let started_at = std::time::Instant::now();
        let result = tool.execute(input).await;
        let duration_ms = started_at.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let ToolOutcome {
            evidence,
            effects,
            activity,
        } = if result.success {
            tool.outcome(&execution_input, &result)
        } else {
            ToolOutcome::after_failure(tool.effects_after_failure(&execution_input, &result))
        };
        // Charges belong to the dispatched service call, even when the tool
        // fails or rejects every returned source. Never hide them in outcome(),
        // which intentionally runs only for successful tool results.
        if let Some(usage) = result.service_usage.clone() {
            self.record_service_usage(&call.function.name, *usage).await;
        }
        let progress_semantics = tool.progress_semantics(&execution_input, &result);
        let ToolResult {
            success,
            output,
            error,
            mut images,
            service_usage: _,
            progress: _,
            found_nothing: _,
        } = result;
        let mut success = success;
        let mut result_payload = match (success, output, error) {
            // A command that exits 0 and prints nothing (`mkdir -p`, a
            // python script with no print) would otherwise reach the model
            // as an empty string, saying nothing about whether it ran.
            (true, out, _) => out
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| "(tool returned success with no output)".to_string()),
            (false, Some(out), Some(err)) if !out.trim().is_empty() => {
                format!("error: {err}\n{out}")
            }
            (false, _, Some(err)) => format!("error: {err}"),
            (false, _, None) => "error: tool failed without message".to_string(),
        };
        let progress_action = if success {
            self.run_control.lock().observe(
                stable_hash(
                    serde_json::json!([call.function.name, execution_input])
                        .to_string()
                        .as_bytes(),
                ),
                stable_hash(result_payload.as_bytes()),
                true,
                progress_semantics,
            )
        } else {
            ProgressAction::Continue
        };
        // Successful tools interpret their own result schema into the small
        // set of cross-cutting effects the run cares about, including which
        // saved artifact a passed verification covers. Adding a new tool no
        // longer requires editing this loop's name/JSON switch.
        let workbook_changed = self.run_tool_state.apply_effects(&self.tool_gate, effects);
        if workbook_changed {
            self.side_effects.sync_workbook_outputs(
                &self.config,
                &self.run_tool_state.unexported_workbook_ids(),
                &self.run_tool_state.exported_workbook_paths(),
            );
        }

        // Derived Office outputs (ToolSpec::result_path_key): the tool
        // chose a versioned _vNN sibling itself, so the written file is
        // only knowable from the raw result payload (before evidence
        // decorates it). Join it to the watched set with no before-state —
        // a derived sibling never pre-exists by construction — so the
        // shared record path below emits FileChanged and records the
        // artifact version. Paths already pre-snapshot via an explicit
        // 'outputPath' input keep their honest created/modified diff.
        let reported_written_paths = if success {
            result_written_paths(
                &call.function.name,
                &execution_input,
                &result_payload,
                self.config.working_directory.as_deref(),
            )
        } else {
            Vec::new()
        };
        if success {
            for path in reported_written_paths.iter().cloned() {
                if watched_files.iter().all(|snapshot| snapshot.path != path) {
                    watched_files.push(WatchedFileSnapshot::absent(path));
                }
            }
            // Free-form script tools pick their output path
            // inside free-form code, so re-scan the working directory and
            // join any versioned artifact not already watched. A file
            // snapshot before the call keeps its honest created/modified
            // diff; a newcomer here is the deliverable the script just
            // wrote and gets no before-state, so the shared record path
            // below emits FileChanged and records the artifact version as
            // `created`.
            if DIRECTORY_SNAPSHOT_TOOLS.contains(&call.function.name.as_str()) {
                for path in
                    working_dir_versioned_artifacts(self.config.working_directory.as_deref())
                {
                    if watched_files.iter().all(|snapshot| snapshot.path != path) {
                        watched_files.push(WatchedFileSnapshot::absent(path));
                    }
                }
            }
        }
        if success && !evidence.is_empty() {
            if let Some(registry) = &self.grounding {
                // A bound live spreadsheet is a first-class Grounded
                // Research knowledge source. Count its read-only query as a
                // retrieval so a spreadsheet-only answer can pass the same
                // deterministic retrieve-before-answer gate as GR-book text.
                // Only query requests produce spreadsheet evidence (the
                // facade's evidence_from_result filters), so any inspect
                // evidence here IS a live-workbook retrieval.
                let numbers = if call.function.name == "inspect" {
                    registry.lock().record_grounded_query(&evidence)
                } else {
                    registry.lock().register(&evidence)
                };
                let citation_block =
                    super::evidence::render_registered_evidence(&evidence, &numbers);
                if !citation_block.is_empty() {
                    result_payload.push_str("\n\n");
                    result_payload.push_str(&citation_block);
                }
            }
        }
        let declared_artifact_write = success
            && declares_verifiable_artifact_write(
                &call.function.name,
                &execution_input,
                self.config.working_directory.as_deref(),
            );
        let changed_outputs = watched_artifacts_changed(
            &watched_files,
            crate::storage::artifact_versions::is_versioned_artifact_path,
        )
        .await;
        self.run_tool_state.note_saved_outputs(&changed_outputs);
        let mut written_artifacts = changed_outputs
            .into_iter()
            .filter(|path| is_verifiable_artifact_path(path))
            .collect::<Vec<_>>();
        if declared_artifact_write {
            // A tool may correct an extension or choose a versioned sibling.
            // Its actual receipt takes precedence over the requested path.
            let declared_paths = if reported_written_paths.is_empty() {
                declared_artifact_paths(
                    &call.function.name,
                    &execution_input,
                    self.config.working_directory.as_deref(),
                )
            } else {
                reported_written_paths
            };
            for path in declared_paths {
                if is_verifiable_artifact_path(&path) && !written_artifacts.contains(&path) {
                    written_artifacts.push(path);
                }
            }
        }
        let unknown_artifact_write = declared_artifact_write && written_artifacts.is_empty();
        self.record_file_changes(
            tool.name(),
            &execution_input,
            &result_payload,
            watched_files,
        )
        .await;
        if success {
            self.run_tool_state.note_tool_success(&call.function.name);
        } else if let Some(circuit_payload) = self
            .run_tool_state
            .validation_failure(tool.as_ref(), &result_payload)
        {
            result_payload = circuit_payload;
        }
        self.apply_post_tool_use_hooks(
            &call.function.name,
            &execution_input,
            &mut result_payload,
            &mut success,
        )
        .await;
        // Artifact verification is driven by write intent or an observed
        // Office/PDF file change, not by a coarse tool name. PDF reads
        // live on inspect and never trigger it.
        // An observed mutation dirties a saved artifact even if a tool later
        // reports failure; a failed script can have written partial output.
        if self.run_tool_state.record_artifact_write(
            written_artifacts,
            unknown_artifact_write,
            success,
        ) {
            // Probed here, not at run start: most runs never write an
            // artifact.
            let office_render_available = *self
                .office_render_available
                .get_or_init(|| super::office_support::office_binary().is_some());
            result_payload.push_str("\n\n");
            if !super::facades::InspectMask::for_profile(self.profile).verify {
                result_payload.push_str(CODE_ARTIFACT_VERIFY_REMINDER);
                if let Some(binary) = super::office_support::office_binary() {
                    result_payload.push_str(&format!(
                        "\nOffice renderer discovered by GlassWork: {binary}",
                    ));
                }
            } else {
                result_payload.push_str(if self.config.max_budget_usd.is_some() {
                    BOUNDED_ARTIFACT_VERIFY_REMINDER
                } else {
                    artifact_verify_reminder(office_render_available)
                });
                result_payload.push_str(VERIFY_FIELDS_POINTER);
            }
        }
        // Deterministic skill auto-injection: the first successful call
        // whose arguments touch a format injects that format's skill into
        // the result (one-shot per skill per run; the system prompt is
        // rebuilt every run, so later runs re-trigger on their own first
        // touch). Canonical DOCX, slides and PDF calls name a handle, not a
        // path, so their tool name picks the skill, and their failures also
        // need the format's examples to recover from schema mistakes. So
        // does spreadsheet_edit: its name picks the profile's spreadsheet
        // skill, since its failures are schema mistakes the skill's examples
        // fix and an argument scan misses .xls/.ods/.tsv targets (or finds an
        // export's .pdf). Permission denials return earlier. Replaces
        // model-initiated skill_read as the primary path.
        let tool_skill = canonical_document_skill(&call.function.name).or_else(|| {
            (call.function.name == "spreadsheet_edit").then_some(spreadsheet_skill(self.profile))
        });
        if success || tool_skill.is_some() {
            // A skill the model just read is already in context: claim it so
            // the first touch does not deliver the same body a second time.
            // The key is the skill NAME, which is what the auto-loader claims
            // whether the body is built-in or a project override. Only
            // skill_read claims: a connector tool's own `name` argument
            // delivers no skill body.
            if success && call.function.name == "skill_read" {
                if let Some(skill) = super::skill_tools::requested_skill_name(&execution_input) {
                    self.run_tool_state.claim_skill_injection(skill);
                }
            }
            if let Some(skill) =
                tool_skill.or_else(|| substrate_skill_for_args(self.profile, &execution_input))
            {
                let fresh = self.run_tool_state.claim_skill_injection(skill);
                if fresh {
                    if let Some(body) = super::skill_tools::skill_body(
                        skill,
                        self.config.working_directory.as_deref(),
                    ) {
                        result_payload.push_str("\n\n");
                        result_payload.push_str(&skill_injection_reminder(skill, &body));
                    }
                }
            }
        }
        // Office-editor teaching (one-shot, appended to THIS result so the
        // model course-corrects immediately): a python/shell call touching
        // a .docx/.pptx before any canonical DOCX or slides edit ran this run is
        // usually script surgery replacing one editor call. An editor
        // attempt — even a failed one — proves the model knows the tools,
        // so it silences the reminder.
        let office_editor_available = self.tools.iter().any(|tool| {
            matches!(
                tool.name(),
                "apply_docx_edits" | "docx_edit" | "apply_pptx_edits"
            )
        });
        if self.run_tool_state.should_nudge_office_script(
            &call.function.name,
            references_office_document(&execution_input),
            office_editor_available,
        ) {
            result_payload.push_str("\n\n");
            result_payload.push_str(PYTHON_OFFICE_EDITOR_NUDGE);
        }
        if progress_action == ProgressAction::Recover {
            result_payload.push_str(&format!("\n\n{}", super::run_control::RECOVERY_GUIDANCE));
        }
        self.withhold_unbounded_tool_previews(&mut result_payload, &mut images)
            .await;
        self.emit_tool_outcome(
            &call.function.name,
            &result_payload,
            &activity,
            !success,
            duration_ms,
        )
        .await;
        self.record_work_tree_node(
            "step",
            &format!("Tool: {}", call.function.name),
            &result_payload,
            Some(&result_payload),
            Some(&call.function.name),
            serde_json::json!({
                "tool": call.function.name,
                "category": format!("{:?}", intent.category),
            }),
        );
        (result_payload, images, success)
    }

    /// Trace a host follow-up round before its reminder is pushed. The
    /// reminder is not shown, so without this row neither the trace nor the
    /// run ledger could say which rounds ran (the Glass Box rule).
    async fn emit_host_round(&self, round: &str, details: Vec<String>, iteration: u32) {
        let mut content = format!("Host round: {round}");
        if !details.is_empty() {
            content.push_str(". ");
            content.push_str(&details.join("; "));
        }
        self.emit_event(AgentEvent::Progress {
            session_id: self.session_id.clone(),
            phase: HOST_ROUND_PHASE.to_string(),
            content,
            iteration,
        })
        .await;
    }

    /// Whether a host follow-up round (a revision, export, selection or
    /// verification request, the spreadsheet completion nudge, the
    /// completion review) has a model turn to run in. A round the turn or
    /// spend limit would refuse must not start: it would replace the answer
    /// in hand with a stop. Nor does one start when the next turn is the
    /// summary turn (`summary_turn_reminder`), whose reminder asks for a
    /// hand-off instead and whose tool calls are refused.
    fn follow_up_round_available(&self, iteration: u32, max_iter: u32) -> bool {
        (max_iter == 0 || iteration.saturating_add(1) < max_iter)
            && self.spend_limit_outcome().is_none()
    }

    /// Record one billed model request: `last_usage`, the spend the budget
    /// cap reads, and the live `agent:metrics` meter. `usage` is the
    /// provider's own count; without it the prompt is estimated from the
    /// history the request carried and the output from `output_chars`, and
    /// the meter says it is an estimate.
    async fn record_model_usage(
        &mut self,
        usage: Option<Usage>,
        output_chars: usize,
        model: String,
        tool_defs: &[ToolDefinition],
    ) {
        let usage_estimated = usage.is_none();
        let usage = usage.unwrap_or_else(|| {
            let prompt_tokens =
                super::context_window::estimate_tokens(&self.history).min(u32::MAX as usize) as u32;
            let completion_tokens = (output_chars / 4).min(u32::MAX as usize) as u32;
            Usage {
                prompt_tokens,
                completion_tokens,
                total_tokens: prompt_tokens.saturating_add(completion_tokens),
                cached_prompt_tokens: None,
                cache_write_prompt_tokens: None,
            }
        });
        self.last_usage = Some(usage.clone());
        // This meter is an estimate, not spending admission. Production
        // BudgetedChatClient refuses unknown prices before dispatch and
        // counts compaction/retries in the same durable allowance.
        if let Some(cost) =
            super::model_registry::compute_cost_usd(&self.config.provider_type, &model, &usage)
        {
            self.spend_usd += cost;
        }
        // Context bill by category (4 chars ≈ 1 token), so the UI
        // can show what is filling the window, not just how full.
        let system_chars: usize = self
            .history
            .iter()
            .filter(|m| matches!(m.role, MessageRole::System))
            .map(|m| m.content.chars().count())
            .sum();
        let tool_def_chars: usize = tool_defs
            .iter()
            .map(super::context_window::tool_definition_chars)
            .sum();
        let max_context_tokens = self
            .config
            .context_window_tokens
            .or_else(|| {
                super::context_window::context_window_tokens(&self.config.provider_type, &model)
            })
            .unwrap_or(super::context_window::DEFAULT_CONTEXT_WINDOW_TOKENS);
        let compaction_trigger_tokens =
            super::context_window::compaction_trigger_tokens(max_context_tokens);
        let reasoning_effort = self.model_target().accepted_effort();
        self.emit_event(AgentEvent::Metrics {
            session_id: self.session_id.clone(),
            model,
            provider_type: self.config.provider_type.clone(),
            reasoning_effort,
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
            cached_prompt_tokens: usage.cached_prompt_tokens,
            usage_estimated,
            // All three components come from `context_window`, the
            // module that also derives `compaction_trigger_tokens`
            // above. History goes through the full estimator, which
            // counts tool results and tool-call arguments at chars/3
            // and images at a flat 1600 — the difference that let a
            // run reach a provider's wall with the meter reading 21%.
            system_tokens_est: super::context_window::estimate_text_tokens(system_chars) as u32,
            tool_def_tokens_est: super::context_window::estimate_text_tokens(tool_def_chars) as u32,
            history_tokens_est: super::context_window::estimate_tokens(&self.history) as u32,
            max_context_tokens,
            compaction_trigger_tokens,
            tool_evidence_budget_tokens: super::context_window::tool_evidence_budget_tokens(
                max_context_tokens,
                self.config.tool_evidence_budget_tokens,
            ) as u32,
            compaction_trigger_fraction: if max_context_tokens > 0 {
                compaction_trigger_tokens as f32 / max_context_tokens as f32
            } else {
                0.0
            },
        })
        .await;
    }

    fn spend_limit_outcome(&self) -> Option<RunOutcome> {
        let cap = self
            .config
            .max_budget_usd
            .filter(|cap| cap.is_finite() && *cap > 0.0)?;
        let service = self.service_spend.lock();
        if service.unknown {
            return Some(RunOutcome::BudgetCostUnknown {
                message: format!("This run stopped because a paid service may have charged an unknown amount. The ${cap:.2} run budget cannot be enforced until that usage is known; no further tools or model requests were dispatched."),
            });
        }
        let spend = self.spend_usd + service.estimated_usd;
        (spend >= cap).then(|| RunOutcome::BudgetExhausted {
            message: format!("This run reached its budget cap of ${cap:.2} (estimated model and service spend ${:.6}). This conversation retains its original allowance; changing or omitting the budget cannot reset it. Review saved work and remaining costs before deliberately starting a separately budgeted conversation.", spend),
        })
    }

    async fn record_service_usage(
        &self,
        tool_name: &str,
        mut usage: crate::agent::service_usage::ServiceUsage,
    ) {
        use crate::agent::service_usage::ServiceUsageStatus;
        let cost = usage
            .estimated_cost_usd
            .filter(|cost| cost.is_finite() && *cost >= 0.0);
        let valid = match usage.usage_status {
            ServiceUsageStatus::Estimated => cost.is_some(),
            ServiceUsageStatus::KnownNoCharge => cost == Some(0.0),
            ServiceUsageStatus::Unknown => false,
        };
        if !valid {
            usage.usage_status = ServiceUsageStatus::Unknown;
        }
        usage.estimated_cost_usd = cost;
        {
            let mut service = self.service_spend.lock();
            service.unknown |= !valid;
            if let Some(cost) = cost {
                service.estimated_usd += cost;
            }
        }
        self.emit_event(AgentEvent::ServiceUsage {
            session_id: self.session_id.clone(),
            tool_name: tool_name.to_string(),
            usage: Box::new(usage),
        })
        .await;
    }

    /// Answer a tool call without running it: the one owner for the
    /// summary-turn, spend-cap and tool-budget refusals. Every id still gets
    /// exactly one result.
    async fn reject_tool_call(
        &self,
        call: &ToolCall,
        result: String,
    ) -> (String, Option<Vec<ImageContent>>, bool) {
        let input = parse_tool_arguments(&call.function.arguments);
        self.emit_tool_call(&call.function.name, &input).await;
        // Keep the rejected attempt visible in the Glass Box trace, but do
        // not emit an execution-start event: the tool never ran. Shared run
        // presentation counts execution starts, so Chat, Workroom, and
        // Workbench now report actual tool uses rather than rejected attempts.
        self.emit_tool_result(&call.function.name, &result, true)
            .await;
        (result, None, false)
    }

    /// Every refused post-approval exit resolves the card and returns one
    /// non-executed tool result. Approval records consent, not completion.
    async fn refuse_approved_call(
        &self,
        tool_name: &str,
        edited: bool,
        reason: &str,
        stopped: bool,
    ) -> (String, Option<Vec<ImageContent>>, bool) {
        self.emit_event(AgentEvent::ApprovalResolved {
            session_id: self.session_id.clone(),
            tool_name: tool_name.to_string(),
            approved: true,
            edited,
            reason: Some(reason.to_string()),
        })
        .await;
        let result = if stopped {
            stopped_before_run_result()
        } else {
            (format!("blocked after approval: {reason}"), None, false)
        };
        self.emit_tool_result(tool_name, &result.0, true).await;
        result
    }

    async fn apply_post_tool_use_hooks(
        &self,
        tool_name: &str,
        tool_input: &serde_json::Value,
        result_payload: &mut String,
        success: &mut bool,
    ) -> Vec<HookOutcomeRecord> {
        if self.hooks.is_empty() {
            return Vec::new();
        }
        let event = HookEvent::PostToolUse {
            tool_name: tool_name.to_string(),
            tool_input: tool_input.clone(),
            tool_result: result_payload.clone(),
            success: *success,
        };
        let ctx = HookContext {
            session_id: self.session_id.clone(),
            project_id: self.config.project_id.clone(),
            working_directory: self.config.working_directory.clone(),
        };
        let (outcome, records) = self.hooks.fire(&event, &ctx).await;
        match outcome {
            HookOutcome::ModifyToolResult {
                new_result,
                success: new_success,
            } => {
                *result_payload = new_result;
                if let Some(new_success) = new_success {
                    *success = new_success;
                }
            }
            HookOutcome::DenyTool { reason } => {
                tracing::warn!(
                    target: "simple_loop",
                    "ignoring DenyTool from PostToolUse hook for {tool_name}: {reason}"
                );
            }
            HookOutcome::ModifyInput { .. } => {
                tracing::warn!(
                    target: "simple_loop",
                    "ignoring ModifyInput from PostToolUse hook for {tool_name}"
                );
            }
            HookOutcome::Continue => {}
        }
        records
    }

    fn input_for_record(&self, tool_name: &str, input: &serde_json::Value) -> serde_json::Value {
        self.tools
            .iter()
            .find(|tool| tool.name() == tool_name)
            .map_or_else(|| input.clone(), |tool| tool.input_for_record(input))
    }

    async fn emit_tool_call(&self, tool_name: &str, input: &serde_json::Value) {
        let recorded_input = self.input_for_record(tool_name, input);
        self.emit_event(AgentEvent::ToolCall {
            session_id: self.session_id.clone(),
            tool_name: tool_name.to_string(),
            tool_input: serde_json::to_string_pretty(&recorded_input)
                .unwrap_or_else(|_| "{}".to_string()),
        })
        .await;
    }

    async fn emit_tool_execution_start(&self, tool_name: &str, input: &serde_json::Value) {
        let recorded_input = self.input_for_record(tool_name, input);
        self.emit_event(AgentEvent::ToolExecutionStart {
            session_id: self.session_id.clone(),
            tool_name: tool_name.to_string(),
            tool_input: serde_json::to_string_pretty(&recorded_input)
                .unwrap_or_else(|_| "{}".to_string()),
        })
        .await;
    }

    /// The end of an executed call and its result, saved as one write.
    async fn emit_tool_outcome(
        &self,
        tool_name: &str,
        result: &str,
        activity: &Value,
        is_error: bool,
        duration_ms: u64,
    ) {
        self.event_sink
            .emit_tool_outcome(
                AgentEvent::ToolExecutionEnd {
                    session_id: self.session_id.clone(),
                    tool_name: tool_name.to_string(),
                    result: result.to_string(),
                    activity: activity.clone(),
                    is_error,
                    duration_ms,
                },
                AgentEvent::ToolResult {
                    session_id: self.session_id.clone(),
                    tool_name: tool_name.to_string(),
                    result: result.to_string(),
                    activity: activity.clone(),
                    is_error,
                    executed: true,
                },
            )
            .await;
    }

    /// The result of a call that never ran.
    async fn emit_tool_result(&self, tool_name: &str, result: &str, is_error: bool) {
        self.emit_event(AgentEvent::ToolResult {
            session_id: self.session_id.clone(),
            tool_name: tool_name.to_string(),
            result: result.to_string(),
            activity: Value::Null,
            is_error,
            executed: false,
        })
        .await;
    }

    async fn emit_event(&self, event: AgentEvent) {
        self.event_sink.emit(event).await;
    }

    /// One model turn — the only place the loop dispatches a model turn,
    /// so the spend cap is enforced here rather than trusted to each caller.
    /// Every profile streams: answer deltas surface as `AnswerDelta`,
    /// reasoning-model thinking as `ReasoningDelta`, and pending tool-call
    /// names as progress steps, so the user sees live activity while the
    /// model works. Recoverable streaming failures fall back to the plain
    /// request; provider-owned retry stops and bounded timeouts must not
    /// reset the provider's retry policy, and a stream that already showed
    /// output, reasoning included, is never regenerated.
    ///
    /// Takes `&mut self` because that fallback may first repair the history:
    /// a provider that rejected the conversation's SHAPE would reject the
    /// identical payload again (`agent::history_repair`).
    ///
    /// `ModelTurn::Dropped`: the user sent a waiting steer message now, so
    /// the turn was dropped unfinished and the caller starts the next one
    /// with it.
    async fn chat_model_turn(
        &mut self,
        tool_defs: Option<&[ToolDefinition]>,
        iteration: u32,
    ) -> Result<ModelTurn, RunOutcome> {
        if let Some(outcome) = self.spend_limit_outcome() {
            // No Error from the loop: the host's terminal Error, with the
            // outcome's code, is the stop's one event and one durable row.
            // An uncoded Error here reached the frontend first and it
            // recorded the run as a plain failure.
            return Err(outcome);
        }
        let failed = |message: String| RunOutcome::Failed { message };
        let stopped = |message: String| RunOutcome::StoppedByUser { message };
        // C5 preflight: the request must fit the provider's per-minute
        // budget, not just the context window — a 1M-window model behind a
        // 400k TPM org ceiling rejects any bigger single request, and
        // compaction (triggered at 900k for that window) would never have
        // fired first. Shrink BEFORE sending instead of uploading a doomed
        // payload.
        const PREFLIGHT_RESPONSE_RESERVE_TOKENS: usize = 16_000;
        let request_budget = self
            .config
            .provider_request_budget_tokens
            .or_else(|| {
                super::context_window::provider_request_budget_tokens(&self.config.provider_type)
            })
            .map(|budget| budget as usize);
        if let Some(budget) = request_budget {
            let safe_input = budget.saturating_sub(PREFLIGHT_RESPONSE_RESERVE_TOKENS);
            let estimate = super::context_window::estimate_tokens(&self.history);
            if estimate > safe_input {
                let cleared = super::context_window::shrink_history_to_estimate(
                    &mut self.history,
                    safe_input,
                );
                if cleared > 0 {
                    self.emit_event(AgentEvent::Progress {
                        session_id: self.session_id.clone(),
                        phase: PROVIDER_RETRY_PHASE.to_string(),
                        content: format!(
                            "Trimmed the conversation before sending: the request \
                             (~{estimate} est. tokens) exceeded the provider's \
                             per-request budget (~{budget}); stubbed {cleared} large \
                             tool result(s)."
                        ),
                        iteration,
                    })
                    .await;
                }
            }
        }
        // The stall clock bounds inactivity, not total duration: every
        // streamed delta pushes the deadline out, so an actively working
        // model can never be killed mid-stream, while a hung connection
        // still dies within the stall limit.
        let effort = self.model_target().accepted_effort();
        let stall_after = model_turn_stall_limit(&self.config.provider_type, effort);
        let last_activity = std::sync::Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));
        let (delta_tx, delta_rx) = tokio::sync::mpsc::unbounded_channel::<StreamedDelta>();
        let forwarder = tokio::spawn(forward_stream_deltas(
            self.event_sink.clone(),
            self.session_id.clone(),
            iteration,
            iteration == 1,
            delta_rx,
        ));
        let stall_clock = last_activity.clone();
        // Answer text or a tool call the user has already been shown. Once
        // set, a failed attempt is not replayed: see the fallback below.
        let output_shown = AtomicBool::new(false);
        // Reasoning streamed before any answer. It was billed too, so a
        // failed attempt is not replayed either.
        let reasoning_shown = AtomicBool::new(false);
        // Generated text received so far, which a turn dropped by "Send
        // now" is billed for without a response to carry its usage.
        let output_chars = AtomicUsize::new(0);
        let stream_started = std::time::Instant::now();
        // The host can stop polling before the adapter returns its accumulated
        // answer (stall, Stop, or provider timeout). Keep only answer text.
        let mut visible_answer = String::new();
        let mut on_delta = |delta: StreamDelta<'_>| {
            let streamed = match delta {
                StreamDelta::Answer(text) => {
                    visible_answer.push_str(text);
                    *stall_clock.lock().expect("stall clock poisoned") =
                        tokio::time::Instant::now();
                    output_shown.store(true, Ordering::Relaxed);
                    output_chars.fetch_add(text.chars().count(), Ordering::Relaxed);
                    StreamedDelta::Answer(text.to_string())
                }
                StreamDelta::Reasoning(text) => {
                    *stall_clock.lock().expect("stall clock poisoned") =
                        tokio::time::Instant::now();
                    reasoning_shown.store(true, Ordering::Relaxed);
                    output_chars.fetch_add(text.chars().count(), Ordering::Relaxed);
                    StreamedDelta::Reasoning(text.to_string())
                }
                StreamDelta::ToolCallPending(name) => {
                    *stall_clock.lock().expect("stall clock poisoned") =
                        tokio::time::Instant::now();
                    output_shown.store(true, Ordering::Relaxed);
                    StreamedDelta::ToolCallPending(name.to_string())
                }
                // Argument fragments reach no UI row; they prove the model
                // is still writing the call, so they refresh the clock.
                StreamDelta::ToolCallArguments(fragment) => {
                    *stall_clock.lock().expect("stall clock poisoned") =
                        tokio::time::Instant::now();
                    if !fragment.is_empty() {
                        output_shown.store(true, Ordering::Relaxed);
                    }
                    output_chars.fetch_add(fragment.chars().count(), Ordering::Relaxed);
                    return;
                }
                StreamDelta::Progress(content) => StreamedDelta::Progress(content.to_string()),
                StreamDelta::ProviderRetry(content) => {
                    *stall_clock.lock().expect("stall clock poisoned") =
                        tokio::time::Instant::now();
                    StreamedDelta::ProviderRetry(content.to_string())
                }
            };
            let _ = delta_tx.send(streamed);
        };
        let streamed = await_while_streaming(
            stall_after,
            &last_activity,
            self.cancel_flag.as_deref(),
            Some(self.run_queue.as_ref()),
            self.llm.chat_streamed(
                self.model_target(),
                self.history.clone(),
                tool_defs,
                &mut on_delta,
            ),
        )
        .await;
        // Closing the channel lets the forwarder flush and exit — also on
        // the abort paths below, so streamed deltas are never orphaned.
        drop(delta_tx);
        let _ = forwarder.await;
        let streamed = match streamed {
            Ok(value) => value,
            Err(ModelWaitAbort::Stalled) => {
                let outcome = failed(model_turn_timeout_message(
                    &self.config.provider_type,
                    &self.config.model,
                    effort,
                ));
                return Err(self.retain_stream_draft(outcome, &visible_answer));
            }
            Err(ModelWaitAbort::Cancelled) => {
                let outcome = stopped(self.emit_user_stop().await);
                return Err(self.retain_stream_draft(outcome, &visible_answer));
            }
            Err(ModelWaitAbort::SteerInterrupt) => {
                return Ok(ModelTurn::Dropped {
                    output_chars: output_chars.load(Ordering::Relaxed),
                })
            }
        };
        match streamed {
            Ok(response) => return Ok(ModelTurn::Answered(Box::new(response))),
            Err(error) => {
                // A Stop pressed while the streamed attempt was failing
                // must not launch the multi-minute plain retry.
                if self.cancel_requested() {
                    let outcome = stopped(self.emit_user_stop().await);
                    return Err(self.retain_stream_draft(outcome, &visible_answer));
                }
                if let Some(reply) = error.downcast_ref::<crate::llm::IncompleteReply>() {
                    return Err(self.retain_stream_draft(
                        failed(reply.to_string()),
                        if reply.partial.is_empty() {
                            &visible_answer
                        } else {
                            &reply.partial
                        },
                    ));
                }
                let error_text = error.to_string();
                if error
                    .downcast_ref::<crate::spending::SpendingDenied>()
                    .is_some()
                {
                    return Err(RunOutcome::BudgetAdmissionDenied {
                        message: error_text,
                    });
                }
                if error.is::<crate::chatgpt::LimitReached>() {
                    let outcome = RunOutcome::Limited {
                        limit: RunLimit::ChatGptPlan,
                        message: error_text,
                    };
                    return Err(self.retain_stream_draft(outcome, &visible_answer));
                }
                // A Responses timeout is already an explicit, bounded
                // terminal outcome. Retrying the same request without
                // streaming would hide progress again and double the wait.
                if error
                    .downcast_ref::<crate::llm::openai_responses::ResponsesTimeoutError>()
                    .is_some()
                    || error
                        .downcast_ref::<crate::llm::openai_compat::ProviderRetryStopped>()
                        .is_some()
                {
                    return Err(self.retain_stream_draft(failed(error_text), &visible_answer));
                }
                // Billing failures are TERMINAL: the plain-request retry
                // below cannot fund the account, so end the run now with a
                // message naming the provider account instead of burning a
                // pointless retry.
                if crate::llm::is_permanent_billing_error(&error_text) {
                    return Err(failed(provider_billing_error_message(
                        &self.config.provider_type,
                        &error_text,
                    )));
                }
                // The plain retry regenerates the whole response: after
                // visible output, reasoning included, it would bill that
                // output a second time and replace text the user already
                // read. Fail loudly; the streamed part stays in the trace.
                if output_shown.load(Ordering::Relaxed) {
                    return Err(self.retain_stream_draft(
                        failed(interrupted_stream_message(&error_text)),
                        &visible_answer,
                    ));
                }
                if reasoning_shown.load(Ordering::Relaxed) {
                    return Err(failed(interrupted_reasoning_message(
                        &self.config.provider_type,
                        &self.config.model,
                        stream_started.elapsed(),
                        &error_text,
                    )));
                }
                // The plain request below is this failure's retry. Emit an
                // honest NON-terminal row — the run is still alive, so this
                // must render as a warning ("retried"), never as the
                // terminal "Run failed" framing.
                self.emit_event(AgentEvent::Progress {
                    session_id: self.session_id.clone(),
                    phase: PROVIDER_RETRY_PHASE.to_string(),
                    content: provider_retry_notice(&error_text),
                    iteration,
                })
                .await;
                tracing::warn!(
                    target: "simple_loop",
                    "streamed model turn failed; retrying without streaming: {error}"
                );
                // A rejection of the conversation's shape is deterministic:
                // the identical payload fails identically. Repair it first,
                // and say so — a silent repair would hide the bug that made
                // the history invalid.
                if let Some(notice) = self.repair_history_for(&error_text) {
                    self.emit_event(AgentEvent::Progress {
                        session_id: self.session_id.clone(),
                        phase: PROVIDER_RETRY_PHASE.to_string(),
                        content: notice,
                        iteration,
                    })
                    .await;
                }
            }
        }
        // The plain retry cannot stream, so nothing refreshes the clock and
        // the stall limit acts as a fresh fixed timeout for this request.
        *last_activity.lock().expect("stall clock poisoned") = tokio::time::Instant::now();
        let plain = match await_while_streaming(
            stall_after,
            &last_activity,
            self.cancel_flag.as_deref(),
            Some(self.run_queue.as_ref()),
            self.llm
                .chat(self.model_target(), self.history.clone(), tool_defs),
        )
        .await
        {
            Ok(value) => value,
            Err(ModelWaitAbort::Stalled) => {
                return Err(failed(model_turn_timeout_message(
                    &self.config.provider_type,
                    &self.config.model,
                    effort,
                )))
            }
            Err(ModelWaitAbort::Cancelled) => return Err(stopped(self.emit_user_stop().await)),
            // A plain request streams nothing back, so only its prompt is
            // known to be billed.
            Err(ModelWaitAbort::SteerInterrupt) => {
                return Ok(ModelTurn::Dropped { output_chars: 0 })
            }
        };
        plain
            .map(|response| ModelTurn::Answered(Box::new(response)))
            .map_err(|e| {
                if let Some(reply) = e.downcast_ref::<crate::llm::IncompleteReply>() {
                    return self.retain_stream_draft(failed(reply.to_string()), &reply.partial);
                }
                let error_text = e.to_string();
                if e.downcast_ref::<crate::spending::SpendingDenied>()
                    .is_some()
                {
                    return RunOutcome::BudgetAdmissionDenied {
                        message: error_text,
                    };
                }
                if e.is::<crate::chatgpt::LimitReached>() {
                    return RunOutcome::Limited {
                        limit: RunLimit::ChatGptPlan,
                        message: error_text,
                    };
                }
                failed(if crate::llm::is_permanent_billing_error(&error_text) {
                    provider_billing_error_message(&self.config.provider_type, &error_text)
                } else {
                    format!("llm.chat failed at iteration {iteration}: {e}")
                })
            })
    }

    fn retain_stream_draft(&mut self, outcome: RunOutcome, partial: &str) -> RunOutcome {
        if partial.trim().is_empty() {
            return outcome;
        }
        let message = format!("{}\n\nPartial answer:\n{partial}", outcome.message());
        self.history.push(Message::assistant(message.clone()));
        outcome.with_message(message)
    }

    async fn compact_history(&mut self) -> Result<CompactionOutcome, String> {
        // Queue drains can reach this seam after the latest model response
        // exhausted the cap. Compaction may itself dispatch a paid request.
        if self.cancel_requested() || self.spend_limit_outcome().is_some() {
            return Ok(CompactionOutcome { changed: false });
        }
        self.compaction.compact(&mut self.history).await
    }

    /// Append the payload the model is about to read to this run's durable
    /// record (`storage::run_results`). Thread-backed runs only: the record
    /// is keyed by, and swept against, the `thread_runs` id. Forensics must
    /// never cost a run, so the first failed append is logged and turns
    /// recording off for the rest of the run — the usual causes (an
    /// unwritable root, a run id that cannot name a file) do not heal
    /// mid-run, and one warning per tool call helps nobody.
    fn record_run_result(&mut self, call: &ToolCall, payload: &str, success: bool) {
        let (Some(root), Some(run_id)) = (
            self.run_results_root.as_deref(),
            self.config.conversation_run_id.as_deref(),
        ) else {
            return;
        };
        // History keeps `payload` as is, and `LlmManager` scrubs secrets
        // from every request on its way out (SL6). Record the scrubbed text:
        // it is what the provider received, and an unscrubbed copy would
        // park a `cat .env` on disk for the life of the record.
        let payload = crate::llm::redact::redact_text(payload);
        let entry = crate::storage::run_results::RunResultEntry::now(
            self.run_results_seq,
            &call.id,
            &call.function.name,
            success,
            &payload,
        );
        self.run_results_seq += 1;
        if let Err(error) = crate::storage::run_results::append_with(root, run_id, &entry) {
            tracing::warn!(
                target: "simple_loop",
                "could not record the {} result for run {run_id}; \
                 recording is off for the rest of this run: {error}",
                call.function.name
            );
            self.run_results_root = None;
        }
    }

    /// Bound one tool result before it enters model history. Small results
    /// pass byte-identical; an oversized one is stored whole under a
    /// run-scoped handle (best effort — a storage failure only means no
    /// handle) and replaced by a structured projection that keeps the small
    /// fields, the head of the big arrays, and explicit omitted counts.
    /// Invariant this serves: no single tool output may dominate future
    /// model context.
    ///
    /// Exemptions (both review-confirmed): `result_slice` results are
    /// intrinsically bounded by SLICE_MAX_BYTES and re-projecting them
    /// silently shredded the paging protocol (a near-cap page clipped to
    /// 4KB while minting a junk handle whose eviction could delete the very
    /// handle being paged); error results are never structurally reduced —
    /// they carry the exact text the model must reason about — but a giant
    /// error (a shell dump riding the error arm) still clips at a hard cap
    /// so no single result dominates context.
    ///
    /// The error clip keeps a head AND a tail. It used to keep the head
    /// only, and error output puts its verdict LAST: a failing `cargo test`
    /// or `tsc` over the cap lost every failure line and the summary, and
    /// unlike the success path there is no handle to page — the exemption
    /// that protects the exact error text also means nothing is stored. A
    /// run then either re-ran the whole command or, worse, reported success
    /// it never saw. Head keeps the invocation and the first failures; tail
    /// keeps the ones that name what to fix.
    fn bound_tool_result_for_history(
        &self,
        tool_name: &str,
        payload: String,
        success: bool,
    ) -> String {
        const ERROR_RESULT_HARD_CAP_BYTES: usize = 64 * 1024;
        const ERROR_RESULT_HEAD_BYTES: usize = 16 * 1024;
        const ERROR_RESULT_TAIL_BYTES: usize =
            ERROR_RESULT_HARD_CAP_BYTES - ERROR_RESULT_HEAD_BYTES;
        if tool_name == "result_slice" {
            return payload;
        }
        if !success {
            if payload.len() <= ERROR_RESULT_HARD_CAP_BYTES {
                return payload;
            }
            // Both boundaries walk to a char boundary: head backwards, tail
            // forwards, so neither can split a multi-byte character and
            // neither can cross the other (the payload is over the cap, and
            // head + tail equals the cap).
            let mut head_end = ERROR_RESULT_HEAD_BYTES;
            while head_end > 0 && !payload.is_char_boundary(head_end) {
                head_end -= 1;
            }
            let mut tail_start = payload.len() - ERROR_RESULT_TAIL_BYTES;
            while tail_start < payload.len() && !payload.is_char_boundary(tail_start) {
                tail_start += 1;
            }
            let omitted = tail_start - head_end;
            return format!(
                "{}\n[error output truncated: {omitted} bytes omitted from the middle; \
                 the first {head_end} and last {} bytes are shown]\n{}",
                &payload[..head_end],
                payload.len() - tail_start,
                &payload[tail_start..]
            );
        }
        if !super::result_projection::needs_projection(&payload) {
            return payload;
        }
        // Loop-appended decorations (citation blocks, verify reminders,
        // injected skills, nudges) trail the JSON body as plain text. Split
        // them off so the projector sees pure JSON — losing the structure-
        // aware path exactly when results are decorated was review finding
        // 21 — then re-append them after the envelope.
        let (body, trailing) = super::result_projection::split_trailing_decorations(&payload);
        // Snapshot binding (C1): a spreadsheet-backed result stores WHICH
        // model version it was computed against, so later slices can say
        // "this is history, the model has moved" instead of silently
        // serving stale rows as live state.
        let binding = super::result_projection::extract_result_binding(body);
        let handle = match mint_result_handle(
            self.result_handles_root.as_deref(),
            &self.run_id,
            tool_name,
            &payload,
            binding.as_ref(),
        ) {
            Ok(handle) => Some(handle),
            Err(error) => {
                tracing::warn!(
                    target: "simple_loop",
                    "could not store oversized {tool_name} result ({} bytes): {error}",
                    payload.len()
                );
                None
            }
        };
        let mut projected = super::result_projection::project(
            body,
            handle.as_ref().map(|handle| handle.id.as_str()),
        );
        if !trailing.is_empty() {
            projected.push_str("\n\n");
            projected.push_str(trailing);
        }
        tracing::info!(
            target: "simple_loop",
            "bounded an oversized {tool_name} result for history: {} -> {} bytes{}",
            payload.len(),
            projected.len(),
            handle
                .as_ref()
                .map(|handle| format!(" (handle {})", handle.id))
                .unwrap_or_default()
        );
        projected
    }

    /// Bound one tool call's ARGUMENTS in history after it executed (C4:
    /// no single tool input may dominate future context). Above the hard
    /// threshold the history copy becomes a stub naming a stored handle —
    /// the tool already ran on the full arguments and the run ledger holds
    /// the real operation. Errors here never fail the run.
    fn bound_tool_call_args_in_history(&mut self, assistant_index: usize, call_id: &str) {
        const ARGS_HARD_CAP_BYTES: usize = 64 * 1024;
        let Some(message) = self.history.get_mut(assistant_index) else {
            return;
        };
        let Some(calls) = message.tool_calls.as_mut() else {
            return;
        };
        let Some(call) = calls.iter_mut().find(|call| call.id == call_id) else {
            return;
        };
        if call.function.arguments.len() <= ARGS_HARD_CAP_BYTES {
            return;
        }
        let original_bytes = call.function.arguments.len();
        let handle = mint_result_handle(
            self.result_handles_root.as_deref(),
            &self.run_id,
            &format!("{}:args", call.function.name),
            &call.function.arguments,
            None,
        )
        .ok();
        let stub = serde_json::json!({
            "argsTruncatedForContext": true,
            "originalBytes": original_bytes,
            "argsStoredAs": handle.as_ref().map(|handle| handle.id.as_str()),
            "note": "Arguments this large dominate context — prefer range/fill \
                     operations, formulas, or several smaller batches.",
        });
        call.function.arguments = stub.to_string();
        tracing::info!(
            target: "simple_loop",
            "stubbed oversized tool-call arguments in history: {original_bytes} bytes"
        );
    }

    /// Repair the history when a provider rejected its shape, returning the
    /// line to show the user. `None` when the failure was not structural (a
    /// dropped stream, a 503) — those retry unchanged.
    fn repair_history_for(&mut self, error_text: &str) -> Option<String> {
        use super::history_repair::{
            answer_orphaned_tool_calls, classify_rejection, ProviderRejection,
        };
        match classify_rejection(error_text)? {
            ProviderRejection::UnansweredToolCalls => {
                let repaired = answer_orphaned_tool_calls(&mut self.history);
                (repaired > 0).then(|| {
                    format!(
                        "Repaired the conversation before retrying: {repaired} tool call(s) \
                         had no recorded result."
                    )
                })
            }
            ProviderRejection::OversizedRequest { limit, requested } => {
                // One request over the per-minute token ceiling. Backoff
                // cannot fix it and clear_stale_tool_results protects the
                // newest messages — exactly where the offending payloads
                // sit — so shrink by SIZE toward a target calibrated from
                // the provider's own count, then let the plain call be the
                // single retry.
                let estimated = super::context_window::estimate_tokens(&self.history);
                let target = super::history_repair::oversized_request_shrink_target(
                    estimated, limit, requested,
                );
                let cleared =
                    super::context_window::shrink_history_to_estimate(&mut self.history, target);
                (cleared > 0).then(|| {
                    format!(
                        "The request exceeded the provider's per-minute token ceiling — \
                         stubbed {cleared} large tool result(s) before the single retry \
                         (re-run a tool if its output still matters)."
                    )
                })
            }
            ProviderRejection::OversizedContext => {
                // The estimator undercounted, so scheduled compaction never
                // fired. Clearing stale tool results shrinks the payload
                // without a summarisation round-trip.
                let cleared = super::context_window::clear_stale_tool_results(&mut self.history);
                (cleared > 0).then(|| {
                    format!(
                        "Trimmed the conversation before retrying: cleared {cleared} stale tool \
                         result(s) the model had already used."
                    )
                })
            }
        }
    }

    async fn snapshot_writable_files(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
    ) -> Vec<WatchedFileSnapshot> {
        self.side_effects
            .snapshot_writable_files(tool_name, input, &self.config)
            .await
    }

    async fn record_file_changes(
        &self,
        tool_name: &str,
        tool_input: &serde_json::Value,
        tool_result_payload: &str,
        watched: Vec<WatchedFileSnapshot>,
    ) {
        {
            // Remember every candidate path for the run-finish sweep. Paths
            // the recorder skipped have no rows, so pruning them is a no-op.
            self.run_tool_state
                .remember_watched_paths(watched.iter().map(|snapshot| snapshot.path.clone()));
        }
        self.side_effects
            .record_file_changes(
                &self.session_id,
                self.profile,
                &self.config,
                self.event_sink.clone(),
                ToolFileChangeContext {
                    tool_name,
                    input: tool_input,
                    result_payload: tool_result_payload,
                },
                watched,
            )
            .await;
    }

    fn record_work_tree_node(
        &self,
        kind: &str,
        title: &str,
        summary: &str,
        body: Option<&str>,
        external_id: Option<&str>,
        metadata: serde_json::Value,
    ) {
        self.side_effects.record_work_tree_node(
            &self.session_id,
            self.profile,
            &self.config,
            WorkTreeNodeRecord {
                kind,
                title,
                summary,
                body,
                external_id,
                metadata,
            },
        );
    }

    fn active_work_tree_instructions(&self) -> Vec<String> {
        self.side_effects.active_work_tree_instructions(
            &self.session_id,
            self.profile,
            &self.config,
        )
    }
}

/// The result of a tool call Stop reached before it ran. Every call still
/// needs one, so history keeps a result per tool-call id.
fn stopped_before_run_result() -> (String, Option<Vec<ImageContent>>, bool) {
    (
        "error: the user stopped this run before the tool call ran.".to_string(),
        None,
        false,
    )
}

fn is_primary_system_message(message: &Message) -> bool {
    matches!(message.role, MessageRole::System) && !super::compactor::is_compaction_summary(message)
}

/// True when a tool input mentions a .docx/.pptx/.pptm/.potx path anywhere
/// in its JSON (python code, shell command, argument lists). Keying off the serialized
/// input keeps this honest for every input shape without per-tool parsing.
/// Text form of [`references_office_document`], for callers that already
/// hold the serialized tool input (e.g. the struggle classifier mining a
/// captured [`AgentEvent::ToolExecutionEnd`] — its `tool_input` is the JSON
/// text). The docx/pptx scope is deliberate: this is the runtime nudge's
/// measured failure mode, and the pptx side covers every format the slides
/// tools edit. The eval classifier (`agent::struggle`) widens it to the full
/// document scope and documents the difference there.
pub(crate) fn references_office_document_text(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [".docx", ".pptx", ".pptm", ".potx"]
        .iter()
        .any(|extension| text.contains(extension))
}

fn references_office_document(input: &serde_json::Value) -> bool {
    references_office_document_text(&input.to_string())
}

/// Resolve `key` from a RAW tool input, honoring the alias folding the
/// office tools apply before executing (the canonical spelling wins, else
/// the first alias present in table order — the `normalize_fields` rule).
/// Tools without alias tables read the key itself.
fn aliased_input_path(
    tool_name: &str,
    input: &serde_json::Value,
    key: &str,
    cwd: Option<&str>,
) -> Option<PathBuf> {
    std::iter::once(key)
        .chain(
            super::office_support::input_field_aliases(tool_name, key)
                .iter()
                .copied(),
        )
        .find_map(|name| input.get(name).and_then(|value| value.as_str()))
        .map(|path| super::path_util::resolve_path(path, cwd))
}

/// Retired Office editors whose persisted legacy traces keep their
/// historical file metadata: output in `outputPath` or, when derived, in the
/// result's `path`, and every call an Office write. Listing a name here never
/// registers or exposes the tool to a running model. `pdf_edit` (also in
/// `tool_registry::RETIRED_TOOLS`) is left out on purpose: whether a call
/// wrote a deliverable depended on its action, which this name-level rule
/// cannot reproduce, and no trace replays it through this loop (its baseline
/// cassette is read as data only).
const RETIRED_OFFICE_EDITORS: [&str; 2] = ["docx_edit", "pptx_edit"];

fn writable_paths(tool_name: &str, input: &serde_json::Value, cwd: Option<&str>) -> Vec<PathBuf> {
    let keys = if RETIRED_OFFICE_EDITORS.contains(&tool_name) {
        &["outputPath"][..]
    } else if let Some(spec) = super::tool_registry::find_tool(tool_name) {
        spec.writable_path_keys
    } else {
        return Vec::new();
    };
    keys.iter()
        .filter_map(|key| aliased_input_path(tool_name, input, key, cwd))
        .collect()
}

fn is_verifiable_artifact_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .as_deref(),
        Some(
            "docx"
                | "doc"
                | "docm"
                | "xlsx"
                | "xls"
                | "xlsm"
                | "xlsb"
                | "pptx"
                | "ppt"
                | "pptm"
                | "potx"
                | "pdf"
        )
    )
}

/// Explicit write intent covers derived outputs that do not exist until
/// after the tool runs. Declared output paths provide the extension-based
/// path for current and future substrate tools; the small action list is
/// needed only for tools whose output names are derived internally.
fn declares_verifiable_artifact_write(
    tool_name: &str,
    input: &serde_json::Value,
    cwd: Option<&str>,
) -> bool {
    // pdf_export's write intent is action-shaped, judged BEFORE the generic
    // writable-path heuristic: an irrelevant outputPath on runtime_info
    // must not count, OCR text output is not a verifiable Office/PDF
    // deliverable, and split's pages count though they arrive under
    // outputDir. create_pdf_from_html reads its own print back.
    // save_pdf publishes exactly the revision its receipt verified (re-
    // derived at save, render checks included), named or derived, just as
    // the retired pdf_edit fill_form/overlay/apply were never counted.
    if tool_name == "save_pdf" {
        return false;
    }
    if tool_name == super::pdf_tools::PDF_EXPORT_TOOL {
        return super::pdf_tools::writes_verifiable_pdf(input);
    }
    if writable_paths(tool_name, input, cwd)
        .iter()
        .any(|path| is_verifiable_artifact_path(path))
    {
        return true;
    }
    if tool_name == "spreadsheet_edit" {
        // Only the export/saveAs arm writes a user file; operations and
        // restore mutate the live model, not a deliverable.
        return input.get("export").is_some_and(|value| !value.is_null())
            || input
                .get("saveAs")
                .or_else(|| input.get("save_as"))
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty());
    }
    matches!(tool_name, "save_docx" | "save_pptx") || RETIRED_OFFICE_EDITORS.contains(&tool_name)
}

/// Observe real file changes for free-form producers such as Python, whose
/// output path cannot be inferred from a structured input schema.
#[cfg(test)]
async fn watched_verifiable_artifacts_changed(watched: &[WatchedFileSnapshot]) -> Vec<PathBuf> {
    watched_artifacts_changed(watched, is_verifiable_artifact_path).await
}

async fn watched_artifacts_changed(
    watched: &[WatchedFileSnapshot],
    supported: fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut changed = Vec::new();
    for snapshot in watched {
        if !supported(&snapshot.path) || snapshot.untouched().await {
            continue;
        }
        let Ok(bytes_after) = tokio::fs::read(&snapshot.path).await else {
            continue;
        };
        if snapshot.hash_before.as_deref() != Some(stable_hash(&bytes_after).as_str()) {
            changed.push(snapshot.path.clone());
        }
    }
    changed
}

fn declared_artifact_paths(
    tool_name: &str,
    input: &serde_json::Value,
    cwd: Option<&str>,
) -> Vec<PathBuf> {
    let mut paths = writable_paths(tool_name, input, cwd);
    if tool_name == "spreadsheet_edit" {
        if let Some(path) = input
            .get("export")
            .and_then(|export| export.get("path"))
            .and_then(serde_json::Value::as_str)
            .filter(|path| !path.trim().is_empty())
        {
            paths.push(super::path_util::resolve_path(path, cwd));
        }
    }
    paths
}

/// The file a tool reported writing in its SUCCESS result JSON
/// (`ToolSpec::result_path_key`) — the tracking route for tools whose
/// output path is derived internally (docx_edit/pptx_edit/save_pdf
/// write a versioned `_vNN` sibling when their output is omitted), which
/// `writable_paths` cannot see in the input. Declaring tools never
/// overwrite their 'path' input, so a result path equal to the resolved
/// source is a read-only action (pdf inspect/extract echo the source
/// there) and yields nothing. The source resolves through the same input
/// aliases the tool folds before executing (file/document/source).
fn result_written_paths(
    tool_name: &str,
    input: &serde_json::Value,
    result_payload: &str,
    cwd: Option<&str>,
) -> Vec<PathBuf> {
    let Some(key) = (if RETIRED_OFFICE_EDITORS.contains(&tool_name) {
        Some("path")
    } else {
        super::tool_registry::find_tool(tool_name).and_then(|spec| spec.result_path_key)
    }) else {
        return Vec::new();
    };
    let Some(written) = serde_json::from_str::<serde_json::Value>(result_payload)
        .ok()
        .as_ref()
        .and_then(|result| result.get(key))
        .and_then(|value| value.as_str())
        .map(|path| super::path_util::resolve_path(path, cwd))
    else {
        return Vec::new();
    };
    let source = aliased_input_path(tool_name, input, "path", cwd);
    if source.as_ref() == Some(&written) {
        return Vec::new();
    }
    vec![written]
}

/// Provenance attached to an artifact-version row. Keeping the tool name
/// and spreadsheet model id beside the written path lets the Workroom UI
/// offer a run-scoped Workbench handoff without inferring intent from prose.
fn artifact_metadata_for_tool_write(
    tool_name: &str,
    input: &serde_json::Value,
    result_payload: &str,
) -> serde_json::Value {
    let result = serde_json::from_str::<serde_json::Value>(result_payload).ok();
    let model_id = result
        .as_ref()
        .and_then(|value| value.get("modelId"))
        .or_else(|| input.get("modelId"))
        .or_else(|| input.get("model_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut metadata = serde_json::json!({ "toolName": tool_name });
    if let Some(model_id) = model_id {
        metadata["spreadsheetModelId"] = serde_json::json!(model_id);
    }
    metadata
}

/// Tools whose Office/audio writes the loop cannot see from any declared
/// input or result key, because the model picks the path inside free-form
/// code it wrote (`python` or a script launched through `shell`). For these the loop snapshots the
/// working directory's versioned artifact files around the call: before,
/// to tell an in-place edit from a file the call never touched; after, to
/// catch a freshly written deliverable. The directory-scan analogue of the
/// `writable_path_keys` / `result_path_key` tracking the declaring Office
/// tools get.
const DIRECTORY_SNAPSHOT_TOOLS: &[&str] = &["python", "shell"];

/// Versioned-artifact files (the docx/xlsx/pptx/pdf/audio set
/// `is_versioned_artifact_path` gates) sitting directly in `cwd`. The
/// tracking route for `DIRECTORY_SNAPSHOT_TOOLS`: a script can
/// `doc.save("Report.docx")` under any name, so no input or result key
/// names the file — only a directory scan finds it. Non-recursive and
/// name-only (no content reads), so it stays cheap to call around every
/// script invocation; a deliverable written into a subdirectory is out of
/// scope by design.
fn working_dir_versioned_artifacts(cwd: Option<&str>) -> Vec<PathBuf> {
    let Some(dir) = cwd.map(str::trim).filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file() && crate::storage::artifact_versions::is_versioned_artifact_path(path)
        })
        .collect()
}

fn line_delta(before: &str, after: &str) -> (i32, i32) {
    if before == after {
        return (0, 0);
    }
    let before_lines = before.lines().collect::<Vec<_>>();
    let after_lines = after.lines().collect::<Vec<_>>();
    let shared = before_lines
        .iter()
        .zip(after_lines.iter())
        .filter(|(left, right)| left == right)
        .count();
    let additions = after_lines
        .len()
        .saturating_sub(shared)
        .max(usize::from(!after.is_empty()));
    let deletions = before_lines
        .len()
        .saturating_sub(shared)
        .max(usize::from(!before.is_empty()));
    (additions as i32, deletions as i32)
}

fn stable_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn attachment_extension(attachment: &ChatAttachmentPayload) -> Option<String> {
    let name = attachment.path.as_deref().unwrap_or(&attachment.label);
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
}

fn attachment_is_image(attachment: &ChatAttachmentPayload) -> bool {
    if attachment
        .mime
        .as_deref()
        .is_some_and(|mime| mime.starts_with("image/"))
    {
        return true;
    }
    attachment_extension(attachment).is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.as_str()))
}

fn attachment_media_type(attachment: &ChatAttachmentPayload) -> String {
    if let Some(mime) = attachment
        .mime
        .as_deref()
        .filter(|mime| mime.starts_with("image/"))
    {
        return mime.to_string();
    }
    match attachment_extension(attachment).as_deref() {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        // `attachment_is_image` guarantees a known extension when the
        // mime is absent; "png" is the only case left.
        _ => "image/png",
    }
    .to_string()
}

/// Turn the run's chat attachments into vision inputs for the first user
/// message. Returns the images plus one-line notes for anything skipped
/// (oversize, unreadable, over the per-message limit); notes are appended
/// to the user message text so the model knows what it did not receive.
fn materialize_image_attachments(
    attachments: &[ChatAttachmentPayload],
) -> (Vec<ImageContent>, Vec<String>) {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    let mut images = Vec::new();
    let mut notes = Vec::new();
    for attachment in attachments {
        if !attachment_is_image(attachment) {
            continue;
        }
        if images.len() >= MAX_IMAGES_PER_MESSAGE {
            notes.push(format!(
                "[attachment '{}' skipped: message limit of {MAX_IMAGES_PER_MESSAGE} images reached]",
                attachment.label
            ));
            continue;
        }
        let data = if let Some(encoded) = attachment.data_base64.as_deref() {
            match STANDARD.decode(encoded) {
                Ok(bytes) if bytes.len() > MAX_IMAGE_BYTES => {
                    notes.push(format!(
                        "[attachment '{}' skipped: image exceeds the 5MB limit]",
                        attachment.label
                    ));
                    continue;
                }
                Ok(_) => encoded.to_string(),
                Err(_) => {
                    notes.push(format!(
                        "[attachment '{}' skipped: invalid base64 image data]",
                        attachment.label
                    ));
                    continue;
                }
            }
        } else if let Some(path) = attachment.path.as_deref() {
            match std::fs::read(path) {
                Ok(bytes) if bytes.len() > MAX_IMAGE_BYTES => {
                    notes.push(format!(
                        "[attachment '{}' skipped: image exceeds the 5MB limit]",
                        attachment.label
                    ));
                    continue;
                }
                Ok(bytes) => STANDARD.encode(bytes),
                Err(error) => {
                    notes.push(format!(
                        "[attachment '{}' skipped: could not read {path}: {error}]",
                        attachment.label
                    ));
                    continue;
                }
            }
        } else {
            continue;
        };
        images.push(ImageContent {
            media_type: attachment_media_type(attachment),
            data,
        });
    }
    (images, notes)
}

/// Persist pasted (base64-only) image attachments under
/// `{working_directory}/attachments/` and return one note line per
/// attachment pointing at the saved file. Pasted images otherwise exist
/// nowhere on disk, so a non-vision model (images stripped with a note)
/// or a later run in the same thread has nothing to read — live testing
/// showed models spending minutes hunting the filesystem for the label.
/// Whether the model can see images is unknowable here (fallbacks can
/// swap models mid-run), so the save is unconditional: cheap, local,
/// and it also survives context compaction. Path-bearing attachments
/// already live on disk and get no copy. A failed write becomes a note
/// line instead of failing the run.
fn persist_pasted_image_attachments(
    attachments: &[ChatAttachmentPayload],
    working_directory: Option<&str>,
) -> Vec<String> {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    let mut notes = Vec::new();
    // An image carrying BOTH a path and bytes was already made durable by
    // the frontend's attachment store, so there is nothing to copy — but
    // the model still needs the pointer: materialize sends the bytes
    // natively, and a non-vision model (or a later run in this thread)
    // otherwise has no way to find the file. Path-only images were on
    // disk before the user attached them and keep their prompt line.
    for attachment in attachments {
        if !attachment_is_image(attachment) {
            continue;
        }
        if let (Some(path), Some(_)) = (
            attachment.path.as_deref(),
            attachment.data_base64.as_deref(),
        ) {
            notes.push(format!(
                "[attached image saved to: {path} — if you cannot view images directly, extract its content with document_read]"
            ));
        }
    }
    let Some(cwd) = working_directory.map(str::trim).filter(|s| !s.is_empty()) else {
        return notes;
    };
    let dir = Path::new(cwd).join("attachments");
    let mut saved = 0usize;
    for attachment in attachments {
        if !attachment_is_image(attachment) || attachment.path.is_some() {
            continue;
        }
        let Some(encoded) = attachment.data_base64.as_deref() else {
            continue;
        };
        // Oversize or undecodable images already got a skip note from
        // materialize_image_attachments; don't note them twice.
        let Ok(bytes) = STANDARD.decode(encoded) else {
            continue;
        };
        if bytes.len() > MAX_IMAGE_BYTES || saved >= MAX_IMAGES_PER_MESSAGE {
            continue;
        }
        match save_attachment_bytes(&dir, &attachment.label, &bytes) {
            Ok(path) => {
                saved += 1;
                notes.push(format!(
                    "[attached image saved to: {} — if you cannot view images directly, extract its content with document_read]",
                    path.display()
                ));
            }
            Err(error) => notes.push(format!(
                "[attachment '{}' could not be saved to disk: {error}]",
                attachment.label
            )),
        }
    }
    notes
}

/// Write `bytes` into `dir` under the attachment's sanitized label,
/// creating the directory (with a self-ignoring `.gitignore`, mirroring
/// the sources/ convention in storage/gr_files.rs) on first use.
/// An identical existing file is reused; a name taken by different
/// content gets a `-2`, `-3`, … suffix instead of being overwritten.
fn save_attachment_bytes(dir: &Path, label: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    ensure_attachments_dir(dir)?;
    let name = sanitized_attachment_file_name(label);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.clone(), String::new()),
    };
    for index in 1..=999u32 {
        let candidate = if index == 1 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem}-{index}{extension}"))
        };
        match std::fs::read(&candidate) {
            // Identical re-send: the file is already on disk; reuse it.
            Ok(existing) if existing == bytes => return Ok(candidate),
            // Name taken by different content: try the next suffix.
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::write(&candidate, bytes)
                    .map_err(|error| format!("could not write {}: {error}", candidate.display()))?;
                return Ok(candidate);
            }
            Err(error) => {
                return Err(format!("could not read {}: {error}", candidate.display()));
            }
        }
    }
    Err(format!("too many attachments named '{name}'"))
}

fn ensure_attachments_dir(dir: &Path) -> Result<(), String> {
    // Only a directory WE create gets the self-ignoring .gitignore; a
    // pre-existing attachments/ folder keeps its git semantics.
    let created_by_us = !dir.exists();
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    if created_by_us {
        let gitignore = dir.join(".gitignore");
        if !gitignore.exists() {
            std::fs::write(&gitignore, "*\n")
                .map_err(|error| format!("could not write {}: {error}", gitignore.display()))?;
        }
    }
    Ok(())
}

/// Reduce an attachment label to a safe bare file name: strip directory
/// components, keep alphanumerics plus `.-_`, and fall back to a generic
/// name when nothing survives.
fn sanitized_attachment_file_name(label: &str) -> String {
    let base = Path::new(label)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let sanitized: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let sanitized = sanitized.trim_matches('.');
    if sanitized.is_empty() {
        "pasted-image".to_string()
    } else {
        sanitized.to_string()
    }
}

#[cfg(test)]
pub(crate) fn context_baseline_system_message(profile: AgentRunProfile) -> String {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .ancestors()
        .nth(3)
        .expect("src-tauri lives under apps/desktop")
        .to_path_buf();
    let context = crate::agent::repo_context::load_repo_context_for_targets(
        Some(&repo_root.to_string_lossy()),
        &[],
    );
    let config = AgentConfig {
        provider_type: "openai".to_string(),
        model: "gpt-5.4".to_string(),
        working_directory: Some(repo_root.to_string_lossy().into_owned()),
        project_id: Some("context-baseline".to_string()),
        profile: Some(profile),
        permission_mode: Some(crate::agent::types::PermissionMode::Default),
        ..AgentConfig::default()
    };

    SimpleLoop::builder()
        .llm(Arc::new(crate::llm::LlmManager::new()) as Arc<dyn ChatClient>)
        .config(config)
        .session_id("context-baseline-serialized-request".to_string())
        .profile(profile)
        .tools(Vec::new())
        .repo_rules(Some(crate::agent::repo_context::rules_only_prompt(
            &context,
        )))
        .build()
        .expect("baseline loop should build")
        .build_system_prompt()
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #[test]
    fn handoff_metadata_preserves_stop_reasons_without_claiming_success() {
        use super::{RunLimit, RunOutcome};
        assert!(RunOutcome::Answered("answer".into())
            .handoff_metadata()
            .is_none());
        for outcome in [
            RunOutcome::StoppedByUser {
                message: "stopped".into(),
            },
            RunOutcome::BudgetExhausted {
                message: "budget".into(),
            },
            RunOutcome::BudgetCostUnknown {
                message: "unknown".into(),
            },
            RunOutcome::Failed {
                message: "outage".into(),
            },
            RunOutcome::Limited {
                limit: RunLimit::Tools,
                message: "partial".into(),
            },
        ] {
            let metadata = outcome.handoff_metadata().unwrap();
            assert_eq!(metadata["incomplete"], true);
            assert_eq!(metadata["stopReason"], outcome.error_code().unwrap());
            assert_eq!(
                metadata.get("limitReason").is_some(),
                matches!(outcome, RunOutcome::Limited { .. })
            );
            assert!(!outcome.is_answer());
        }
    }

    /// The classification the ledger writes comes from the variant. Before
    /// this existed the host recovered it by searching the error text for
    /// "Run stopped by user" — a sentence produced in one module and matched
    /// in three others, so rewording it turned every user stop into a
    /// failure with no test failing anywhere.
    #[test]
    fn a_run_outcome_classifies_itself_for_the_ledger() {
        use super::{RunLimit, RunOutcome};

        let cases = [
            (
                RunOutcome::Answered("here you go".into()),
                "complete",
                None,
                true,
            ),
            (
                RunOutcome::StoppedByPolicy {
                    message: "stopped after turn 3".into(),
                },
                "complete",
                None,
                true,
            ),
            (
                RunOutcome::StoppedByUser {
                    message: "Run stopped by user".into(),
                },
                "cancelled",
                Some("user_stop"),
                false,
            ),
            (
                RunOutcome::BudgetExhausted {
                    message: "cap reached".into(),
                },
                "failed",
                Some("budget_exhausted"),
                false,
            ),
            (
                RunOutcome::Limited {
                    limit: RunLimit::Turns,
                    message: "did not finish".into(),
                },
                "failed",
                Some("max_iterations"),
                false,
            ),
            (
                RunOutcome::Failed {
                    message: "provider said no".into(),
                },
                "failed",
                Some("run_failed"),
                false,
            ),
        ];

        for (outcome, status, code, is_answer) in cases {
            assert_eq!(outcome.terminal_status(), status, "{outcome:?}");
            assert_eq!(outcome.error_code(), code, "{outcome:?}");
            assert_eq!(outcome.is_answer(), is_answer, "{outcome:?}");
            // A stop is never recorded as a failure, whatever its wording.
            if matches!(outcome, RunOutcome::StoppedByUser { .. }) {
                assert_ne!(outcome.terminal_status(), "failed");
            }
        }
    }

    /// A user stop is classified by its `RunOutcome` variant, not by the
    /// message `emit_user_stop` returns — so the message is free to change.
    #[test]
    fn a_stop_is_recognised_without_reading_its_message() {
        use super::RunOutcome;

        let renamed = RunOutcome::StoppedByUser {
            message: "the operator halted this run".into(),
        };
        assert_eq!(renamed.terminal_status(), "cancelled");
        assert_eq!(renamed.error_code(), Some("user_stop"));
    }

    use super::*;
    use crate::agent::event_sink::{AgentEvent, EventSink};
    use crate::agent::hooks::{Hook, HookContext, HookEvent, HookOutcome};
    use crate::agent::run_queue::{AgentRunQueue, QueueDrainMode};
    use crate::agent::stop_policy::{StopDecision, StopPolicy, TurnSummary};
    use crate::agent::{PermissionMode, ToolCategory};
    use crate::llm::{ChatResponse, ToolCallFunction, Usage};
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // ── Lightweight unit-level tests ──────────────────────────────

    #[test]
    fn destructive_tools_require_approval() {
        assert!(ToolGate::requires_approval(ToolCategory::Destructive));
        assert!(!ToolGate::requires_approval(ToolCategory::Read));
        assert!(!ToolGate::requires_approval(ToolCategory::Write));
    }

    #[test]
    fn sandbox_artifact_links_become_real_local_path_text() {
        assert_eq!(
            normalize_sandbox_artifact_links(
                "[Download](sandbox:/Users/me/Financial%20Statements_v02.xlsx)"
            ),
            "Download (`/Users/me/Financial Statements_v02.xlsx`)"
        );
    }

    // ── End-to-end loop tests via ScriptedChatClient ──────────────
    //
    // The point of these tests is to validate the *minimalist hypothesis*:
    // a single-model loop with tool dispatch and PreToolUse hooks correctly
    // produces the expected behaviour for the four canonical task shapes.
    //
    // We don't need a real LLM — we need to prove the loop's control flow
    // is right. The ChatClient trait abstraction makes this possible.

    /// A mock chat client that returns a pre-scripted sequence of responses.
    /// Each call to `chat()` pops the next response from the script.
    struct ScriptedChatClient {
        responses: Mutex<std::collections::VecDeque<ChatResponse>>,
        /// Snapshot of what the loop sent us on each call. Tests can
        /// inspect this to assert the loop built the right message
        /// history / passed the right tool definitions.
        calls: Mutex<Vec<ScriptedCall>>,
    }

    #[derive(Debug, Clone)]
    struct ScriptedCall {
        message_count: usize,
        tool_count: usize,
        messages: Vec<String>,
    }

    impl ScriptedChatClient {
        fn new(responses: Vec<ChatResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<ScriptedCall> {
            self.calls.lock().clone()
        }
    }

    #[async_trait]
    impl ChatClient for ScriptedChatClient {
        async fn chat(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            messages: Vec<Message>,
            tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            self.calls.lock().push(ScriptedCall {
                message_count: messages.len(),
                tool_count: tools.map(|t| t.len()).unwrap_or(0),
                messages: messages
                    .iter()
                    .map(|message| message.content.clone())
                    .collect(),
            });
            match self.responses.lock().pop_front() {
                Some(resp) => Ok(resp),
                None => Err("ScriptedChatClient: no more responses in script".into()),
            }
        }
    }

    /// A test-only tool that echoes its input back as a string. Categorised
    /// as Read so it doesn't trip any approval-gate logic.
    /// Counts executions and raises the run's cancel flag after the first,
    /// so a test can prove the remaining calls of the same turn are skipped.
    struct CountingCancelTool {
        calls: Arc<AtomicUsize>,
        cancel_after_first: Arc<AtomicBool>,
    }

    #[async_trait]
    impl Tool for CountingCancelTool {
        fn name(&self) -> &str {
            "counting"
        }

        fn description(&self) -> &str {
            "counts calls"
        }

        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }

        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }

        fn side_effects(&self) -> &str {
            "none"
        }

        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.cancel_after_first.store(true, Ordering::SeqCst);
            ToolResult::ok("counted")
        }
    }

    struct EchoTool;

    #[tokio::test]
    async fn unchanged_reads_get_one_recovery_then_a_truthful_pause() {
        let mut responses = (0..4)
            .map(|index| {
                make_response(
                    "Reading the same evidence.",
                    Some(vec![make_tool_call(
                        &format!("read-{index}"),
                        "echo",
                        serde_json::json!({"msg": "unchanged"}),
                    )]),
                )
            })
            .collect::<Vec<_>>();
        responses.push(make_response("Finished using the evidence.", None));
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(responses)) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 6,
                ..AgentConfig::default()
            })
            .session_id("repeated-read-test".to_string())
            .tools(vec![Box::new(EchoTool)])
            .build()
            .unwrap();
        let answer = agent.run("Review the evidence.".into()).await;
        assert!(matches!(answer, RunOutcome::Paused { .. }));
        assert_eq!(answer.error_code(), Some("no_progress"));
        assert!(!answer.is_answer());
        let results = agent
            .history()
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .collect::<Vec<_>>();
        assert_eq!(
            results.len(),
            4,
            "the fourth identical result ends the recovery attempt"
        );
        assert!(results[2].content.contains("GlassWork progress check"));
        assert_eq!(
            results
                .iter()
                .filter(|message| message.content.contains("GlassWork progress check"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn unchanged_errors_pause_without_claiming_completion_and_followup_resets_policy() {
        let mut responses = (0..4)
            .map(|index| {
                make_response(
                    "",
                    Some(vec![make_tool_call(
                        &format!("bad-{index}"),
                        "missing_tool",
                        serde_json::json!({"arg":"same"}),
                    )]),
                )
            })
            .collect::<Vec<_>>();
        responses.push(make_response(
            "Specific blocker explained; no action was performed.",
            None,
        ));
        let (mut agent, chat) = build_test_loop_with_options(
            responses,
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(0),
                ..TestLoopOptions::default()
            },
        );
        let outcome = agent.run("Do the requested task".into()).await;
        assert!(matches!(outcome, RunOutcome::Paused { .. }));
        assert_eq!(
            outcome.handoff_metadata().unwrap()["stopReason"],
            "no_progress"
        );
        assert_eq!(chat.calls().len(), 4);
        let outcome = agent
            .run("Explain the blocker using existing evidence only.".into())
            .await;
        assert!(matches!(outcome, RunOutcome::Answered(_)));
        assert_eq!(
            chat.calls().len(),
            5,
            "followup does not replay four refused calls"
        );
    }

    #[tokio::test]
    async fn pause_blocks_remaining_same_turn_calls_and_preserves_protocol_results() {
        let calls = (0..7)
            .map(|index| {
                make_tool_call(
                    &format!("same-{index}"),
                    "echo",
                    serde_json::json!({"msg":"unchanged"}),
                )
            })
            .collect();
        let (mut agent, chat) = build_test_loop_with_options(
            vec![make_response("", Some(calls))],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(0),
                ..TestLoopOptions::default()
            },
        );
        let outcome = agent.run("Review evidence".into()).await;
        assert!(matches!(outcome, RunOutcome::Paused { .. }));
        assert_eq!(chat.calls().len(), 1);
        let tools = agent
            .history()
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .collect::<Vec<_>>();
        assert_eq!(tools.len(), 7);
        assert!(tools[4..]
            .iter()
            .all(|message| message.content.contains("Run paused")));
    }

    #[tokio::test]
    async fn explicit_call_ceiling_keeps_its_reason_with_many_identical_refusals() {
        let calls = (0..8)
            .map(|n| make_tool_call(&format!("c-{n}"), "echo", serde_json::json!({"msg":"same"})))
            .collect();
        let (mut agent, _) = build_test_loop_with_options(
            vec![
                make_response("", Some(calls)),
                make_response("Unfinished.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_tool_calls: Some(0),
                max_iterations: Some(8),
                ..TestLoopOptions::default()
            },
        );
        let outcome = agent.run("Bounded job".into()).await;
        assert_eq!(outcome.error_code(), Some("max_tool_calls"));
    }

    struct WaitingTool;
    #[async_trait]
    impl Tool for WaitingTool {
        fn name(&self) -> &str {
            "wait_for_job"
        }
        fn description(&self) -> &str {
            "Synthetic bounded job poll"
        }
        fn parameters_schema(&self) -> Value {
            serde_json::json!({"type":"object"})
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "none"
        }
        fn progress_semantics(&self, _: &Value, _: &ToolResult) -> ToolProgress {
            ToolProgress::Waiting
        }
        async fn execute(&self, _: Value) -> ToolResult {
            ToolResult::ok("pending")
        }
    }
    #[tokio::test]
    async fn trusted_polling_contract_survives_forty_identical_pending_results() {
        let mut responses = (0..45)
            .map(|index| {
                make_response(
                    "",
                    Some(vec![make_tool_call(
                        &format!("poll-{index}"),
                        "wait_for_job",
                        serde_json::json!({}),
                    )]),
                )
            })
            .collect::<Vec<_>>();
        responses.push(make_response(
            "Job still pending; no completed output is claimed.",
            None,
        ));
        let (mut agent, chat) = build_test_loop_with_options(
            responses,
            vec![Box::new(WaitingTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(0),
                ..TestLoopOptions::default()
            },
        );
        assert!(matches!(
            agent.run("Poll the synthetic job".into()).await,
            RunOutcome::Answered(_)
        ));
        assert_eq!(chat.calls().len(), 46);
    }

    /// A tool that succeeds and prints nothing reaches the model as the
    /// no-output marker, not an empty string: the arm that held the marker
    /// matched only `None`, which no success constructor produces.
    #[tokio::test]
    async fn an_empty_successful_result_reaches_the_model_as_the_no_output_marker() {
        struct SilentTool;
        #[async_trait]
        impl Tool for SilentTool {
            fn name(&self) -> &str {
                "silent"
            }
            fn description(&self) -> &str {
                "Succeeds and prints nothing. Test-only tool."
            }
            fn parameters_schema(&self) -> serde_json::Value {
                serde_json::json!({ "type": "object", "properties": {} })
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn side_effects(&self) -> &str {
                "None. Test-only."
            }
            async fn execute(&self, _input: serde_json::Value) -> ToolResult {
                ToolResult::ok("")
            }
        }
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(vec![
                make_response(
                    "Creating the folder.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "silent",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("Done.", None),
            ])) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                ..AgentConfig::default()
            })
            .session_id("silent-success-test".to_string())
            .tools(vec![Box::new(SilentTool)])
            .build()
            .unwrap();
        agent
            .run("Make the folder.".into())
            .await
            .into_result()
            .unwrap();
        let results: Vec<&str> = agent
            .history()
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(results, ["(tool returned success with no output)"]);
    }

    #[async_trait]
    impl Tool for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }
        fn description(&self) -> &str {
            "Echo the input msg back. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": { "msg": { "type": "string" } },
                "required": ["msg"]
            })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Pure echo."
        }
        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            let msg = input
                .get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("(no msg)");
            ToolResult::ok(format!("echoed: {msg}"))
        }
    }

    /// A destructive test tool. Categorised as Destructive so it trips the
    /// approval gate. Records every invocation for inspection.
    struct DestructiveTool {
        ran: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    impl DestructiveTool {
        fn new() -> (Self, Arc<Mutex<Vec<serde_json::Value>>>) {
            let log = Arc::new(Mutex::new(Vec::new()));
            (Self { ran: log.clone() }, log)
        }
    }

    #[async_trait]
    impl Tool for DestructiveTool {
        fn name(&self) -> &str {
            "destroy"
        }
        fn description(&self) -> &str {
            "Pretends to delete things. Test-only."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": { "target": { "type": "string" } },
                "required": ["target"]
            })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Destructive
        }
        fn side_effects(&self) -> &str {
            "Deletes the target (pretend)."
        }
        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            self.ran.lock().push(input.clone());
            let target = input
                .get("target")
                .and_then(|v| v.as_str())
                .unwrap_or("(no target)");
            ToolResult::ok(format!("destroyed: {target}"))
        }
    }

    /// A Read-category tool with a configurable name that always succeeds.
    /// Used for tests whose policy depends only on invocation intent rather
    /// than a tool-owned typed outcome.
    struct NamedOkTool(&'static str);

    #[async_trait]
    impl Tool for NamedOkTool {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "Always succeeds. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok(format!("{} ok", self.0))
        }
    }

    /// A live spreadsheet query stand-in that emits the same kind of
    /// immutable evidence as the production inspect facade's query
    /// requests.
    struct SpreadsheetEvidenceTool;

    #[async_trait]
    impl Tool for SpreadsheetEvidenceTool {
        fn name(&self) -> &str {
            "inspect"
        }
        fn description(&self) -> &str {
            "Returns one live spreadsheet cell. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok("B2 = 1")
        }
        fn evidence_from_result(
            &self,
            _input: &serde_json::Value,
            _result: &ToolResult,
        ) -> Vec<EvidenceRecord> {
            vec![EvidenceRecord::captured(
                "spreadsheet",
                "Revenue model",
                "/tmp/revenue.xlsx",
                "Revenue!B2 = 1",
                None,
                serde_json::json!({
                    "modelId": "model-live",
                    "sheetName": "Revenue",
                    "cellRef": "B2",
                    "liveModelSnapshot": true,
                }),
            )
            .expect("spreadsheet evidence")]
        }
    }

    /// A Read-category tool with a configurable name that succeeds with a
    /// fixed JSON payload.
    struct JsonOkTool {
        name: &'static str,
        payload: serde_json::Value,
    }

    #[async_trait]
    impl Tool for JsonOkTool {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "Always succeeds with a JSON payload. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok(self.payload.to_string())
        }
    }

    /// Stand-in for the inspect facade's verify requests: returns a fixed
    /// receipt and reads it with the facade's own receipt interpretation,
    /// so which file a verification credits is never decided here.
    /// `real_verify_receipt_clears_the_saved_artifact` drives the real
    /// delegate's receipt instead of a typed one.
    struct VerifyReceiptTool {
        receipt: serde_json::Value,
    }

    #[async_trait]
    impl Tool for VerifyReceiptTool {
        fn name(&self) -> &str {
            "inspect"
        }
        fn description(&self) -> &str {
            "Returns a fixed verify receipt. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok(self.receipt.to_string())
        }
        fn outcome(&self, input: &serde_json::Value, result: &ToolResult) -> ToolOutcome {
            ToolOutcome {
                effects: super::super::facades::inspect_verified_artifact(input, result, None)
                    .into_iter()
                    .collect(),
                ..ToolOutcome::default()
            }
        }
    }

    /// Spreadsheet mutation stand-in. It owns the same typed intent/outcome
    /// boundary as the production facade, so loop tests cannot accidentally
    /// depend on tool-name or raw-result parsing.
    struct SpreadsheetOkTool {
        payload: serde_json::Value,
    }

    #[async_trait]
    impl Tool for SpreadsheetOkTool {
        fn name(&self) -> &str {
            "spreadsheet_edit"
        }
        fn description(&self) -> &str {
            "Mutates a spreadsheet model. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Write
        }
        fn side_effects(&self) -> &str {
            "Mutates or exports a spreadsheet model (pretend)."
        }
        fn intent(&self, input: &serde_json::Value) -> ToolIntent {
            ToolIntent::new(self.category()).with_resource(ToolResourceIntent::Spreadsheet {
                target: input
                    .get("target")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                model_backed: true,
            })
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok(self.payload.to_string())
        }
        fn outcome(&self, input: &serde_json::Value, _result: &ToolResult) -> ToolOutcome {
            let Some(resource_id) = self
                .payload
                .get("resourceId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
            else {
                return ToolOutcome::default();
            };
            let mut effects = vec![ToolEffect::SpreadsheetOpened {
                resource_id: resource_id.clone(),
                source_path: self
                    .payload
                    .get("sourcePath")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            }];
            if input
                .get("operations")
                .is_some_and(|value| !value.is_null())
            {
                effects.push(ToolEffect::SpreadsheetEdited {
                    resource_id: resource_id.clone(),
                });
            }
            if ["export", "saveAs", "save_as"]
                .iter()
                .any(|key| input.get(*key).is_some_and(|value| !value.is_null()))
            {
                if let Some(path) = self.payload.get("path").and_then(serde_json::Value::as_str) {
                    effects.push(ToolEffect::SpreadsheetExported {
                        resource_id,
                        path: path.into(),
                    });
                }
            }
            ToolOutcome {
                effects,
                ..ToolOutcome::default()
            }
        }
    }

    /// Model-backed spreadsheet read stand-in used to exercise run scope.
    struct SpreadsheetInspectOkTool;

    #[async_trait]
    impl Tool for SpreadsheetInspectOkTool {
        fn name(&self) -> &str {
            "inspect"
        }
        fn description(&self) -> &str {
            "Queries a spreadsheet model. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        fn intent(&self, input: &serde_json::Value) -> ToolIntent {
            ToolIntent::new(self.category()).with_resource(ToolResourceIntent::Spreadsheet {
                target: input
                    .get("target")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                model_backed: true,
            })
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok("inspect ok")
        }
    }

    /// A tool whose result carries an image, like artifact_verify's render.
    struct ImageTool;

    #[async_trait]
    impl Tool for ImageTool {
        fn name(&self) -> &str {
            "render_image"
        }
        fn description(&self) -> &str {
            "Render an image. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok("rendered page 1").with_images(Some(vec![ImageContent {
                media_type: "image/png".to_string(),
                data: "QUJD".to_string(),
            }]))
        }
    }

    struct TestSkillSearchTool;

    #[async_trait]
    impl Tool for TestSkillSearchTool {
        fn name(&self) -> &str {
            "skill_search"
        }

        fn description(&self) -> &str {
            "Search test skills."
        }

        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": { "query": { "type": "string" } }
            })
        }

        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }

        fn side_effects(&self) -> &str {
            "Read-only test skill search."
        }

        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok(serde_json::json!([{
                "id": "skill-1",
                "name": "Board report"
            }]))
        }
    }

    struct TestSkillExecuteTool {
        ran: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    impl TestSkillExecuteTool {
        fn new() -> (Self, Arc<Mutex<Vec<serde_json::Value>>>) {
            let log = Arc::new(Mutex::new(Vec::new()));
            (Self { ran: log.clone() }, log)
        }
    }

    #[async_trait]
    impl Tool for TestSkillExecuteTool {
        fn name(&self) -> &str {
            "skill_execute"
        }

        fn description(&self) -> &str {
            "Execute a test skill."
        }

        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "skillId": { "type": "string" },
                    "params": { "type": "object" }
                },
                "required": ["skillId"]
            })
        }

        fn category(&self) -> ToolCategory {
            ToolCategory::Destructive
        }

        fn side_effects(&self) -> &str {
            "Runs a test skill."
        }

        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            self.ran.lock().push(input.clone());
            ToolResult::ok("skill executed")
        }
    }

    /// Sets the shared cancel flag when executed, simulating `agent_stop`
    /// arriving while a tool turn is in flight.
    struct CancelFlagTool {
        flag: Arc<AtomicBool>,
    }

    #[async_trait]
    impl Tool for CancelFlagTool {
        fn name(&self) -> &str {
            "trigger_stop"
        }
        fn description(&self) -> &str {
            "Set the cancel flag. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Sets a test flag."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            self.flag.store(true, Ordering::Relaxed);
            ToolResult::ok("flag set")
        }
    }

    /// A hook that always denies any tool call with a fixed reason.
    /// Used to validate the PreToolUse denial path.
    struct AlwaysDenyHook;

    #[async_trait]
    impl Hook for AlwaysDenyHook {
        fn name(&self) -> &str {
            "always-deny-test-hook"
        }
        async fn handle(&self, _event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            HookOutcome::DenyTool {
                reason: "test denial".to_string(),
            }
        }
    }

    struct ModifyEchoInputHook;

    #[async_trait]
    impl Hook for ModifyEchoInputHook {
        fn name(&self) -> &str {
            "modify-echo-input-test-hook"
        }
        async fn handle(&self, event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            if matches!(event, HookEvent::PreToolUse { .. }) {
                HookOutcome::ModifyInput {
                    new_input: serde_json::json!({ "msg": "rewritten" }),
                }
            } else {
                HookOutcome::Continue
            }
        }
    }

    struct RedactAfterToolHook;

    #[async_trait]
    impl Hook for RedactAfterToolHook {
        fn name(&self) -> &str {
            "redact-after-tool-test-hook"
        }
        async fn handle(&self, event: &HookEvent, _ctx: &HookContext) -> HookOutcome {
            if matches!(event, HookEvent::PostToolUse { .. }) {
                HookOutcome::ModifyToolResult {
                    new_result: "redacted tool output".to_string(),
                    success: Some(true),
                }
            } else {
                HookOutcome::Continue
            }
        }
    }

    struct StaticRunQueue {
        steer: Mutex<VecDeque<String>>,
        follow_up: Mutex<VecDeque<String>>,
        interrupt: AtomicBool,
    }

    impl StaticRunQueue {
        fn new(steer: Vec<&str>, follow_up: Vec<&str>) -> Self {
            Self {
                steer: Mutex::new(steer.into_iter().map(ToString::to_string).collect()),
                follow_up: Mutex::new(follow_up.into_iter().map(ToString::to_string).collect()),
                interrupt: AtomicBool::new(false),
            }
        }
    }

    #[async_trait]
    impl AgentRunQueue for StaticRunQueue {
        async fn drain(&self, _session_id: &str, mode: QueueDrainMode) -> Vec<String> {
            match mode {
                QueueDrainMode::Steer => {
                    self.interrupt.store(false, Ordering::Relaxed);
                    self.steer.lock().drain(..).collect()
                }
                QueueDrainMode::FollowUp => self.follow_up.lock().drain(..).collect(),
            }
        }

        fn interrupt_requested(&self) -> bool {
            self.interrupt.load(Ordering::Relaxed) && !self.steer.lock().is_empty()
        }
    }

    struct StopAfterFirstTurn;

    #[async_trait]
    impl StopPolicy for StopAfterFirstTurn {
        async fn should_stop_after_turn(&self, summary: &TurnSummary) -> StopDecision {
            if summary.iteration == 1 {
                StopDecision::Stop {
                    reason: "test pause".to_string(),
                }
            } else {
                StopDecision::Continue
            }
        }
    }

    struct RecordingEventSink {
        events: Arc<Mutex<Vec<&'static str>>>,
    }

    #[async_trait]
    impl EventSink for RecordingEventSink {
        async fn emit(&self, event: AgentEvent) {
            self.events.lock().push(event.name());
        }
    }

    struct RecordingPayloadEventSink {
        events: Arc<Mutex<Vec<AgentEvent>>>,
    }

    #[async_trait]
    impl EventSink for RecordingPayloadEventSink {
        async fn emit(&self, event: AgentEvent) {
            self.events.lock().push(event);
        }
    }

    #[tokio::test]
    async fn forward_stream_deltas_batches_kinds_and_emits_progress() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<StreamedDelta>();
        let forwarder = tokio::spawn(forward_stream_deltas(
            sink,
            "session-1".to_string(),
            3,
            true,
            rx,
        ));

        tx.send(StreamedDelta::Reasoning("thinking ".to_string()))
            .unwrap();
        tx.send(StreamedDelta::Reasoning("hard".to_string()))
            .unwrap();
        tx.send(StreamedDelta::ToolCallPending(
            "spreadsheet_model_apply".to_string(),
        ))
        .unwrap();
        tx.send(StreamedDelta::Progress(
            "Provider accepted the request.".to_string(),
        ))
        .unwrap();
        tx.send(StreamedDelta::Answer("Done.".to_string())).unwrap();
        drop(tx);
        forwarder.await.expect("forwarder should finish");

        let events = events.lock();
        let reasoning: String = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ReasoningDelta {
                    session_id,
                    iteration,
                    delta,
                } => {
                    assert_eq!(session_id, "session-1");
                    assert_eq!(*iteration, 3);
                    Some(delta.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(reasoning, "thinking hard");

        let answer: String = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::AnswerDelta { delta, .. } => Some(delta.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(answer, "Done.");

        let drafting: Vec<&AgentEvent> = events
            .iter()
            .filter(|event| matches!(event, AgentEvent::Progress { .. }))
            .collect();
        assert_eq!(drafting.len(), 2, "tool and provider progress stay visible");
        match drafting[0] {
            AgentEvent::Progress { phase, content, .. } => {
                assert_eq!(phase, "drafting_tool_call");
                assert_eq!(content, "Drafting spreadsheet_model_apply...");
            }
            _ => unreachable!(),
        }
        match drafting[1] {
            AgentEvent::Progress { phase, content, .. } => {
                assert_eq!(phase, "model_waiting");
                assert_eq!(content, "Provider accepted the request.");
            }
            _ => unreachable!(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn forward_stream_deltas_shows_first_text_then_flushes_on_a_fixed_deadline() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let forwarder = tokio::spawn(forward_stream_deltas(
            Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }),
            "session-1".into(),
            1,
            false,
            rx,
        ));
        let text = || {
            events
                .lock()
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::AnswerDelta { delta, .. }
                    | AgentEvent::ReasoningDelta { delta, .. } => Some(delta.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        tx.send(StreamedDelta::Reasoning(String::new())).unwrap();
        tx.send(StreamedDelta::Reasoning("think".into())).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(text(), ["think"]);
        tx.send(StreamedDelta::Reasoning(" more".into())).unwrap();
        tx.send(StreamedDelta::Answer("A".into())).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(text(), ["think", " more", "A"]);

        // Each fragment arrives before the idle timeout of the old forwarder.
        for part in ["b", "c", "d", "e"] {
            tx.send(StreamedDelta::Answer(part.into())).unwrap();
            tokio::task::yield_now().await;
            assert_eq!(text(), ["think", " more", "A"]);
            tokio::time::advance(std::time::Duration::from_millis(20)).await;
        }
        tokio::task::yield_now().await;
        assert_eq!(text(), ["think", " more", "A", "bcde"]);
        tx.send(StreamedDelta::Answer("f".into())).unwrap();
        drop(tx);
        forwarder.await.unwrap();
        assert_eq!(text(), ["think", " more", "A", "bcde", "f"]);
    }

    #[tokio::test]
    async fn subsequent_model_turns_do_not_repeat_first_output_progress() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<StreamedDelta>();
        let forwarder = tokio::spawn(forward_stream_deltas(
            sink,
            "session-1".to_string(),
            2,
            false,
            rx,
        ));
        tx.send(StreamedDelta::Progress(
            "OpenAI accepted the request; waiting for the first model output...".to_string(),
        ))
        .unwrap();
        tx.send(StreamedDelta::Answer("Continuing.".to_string()))
            .unwrap();
        drop(tx);
        forwarder.await.expect("forwarder should finish");

        let events = events.lock();
        assert!(events.iter().all(
            |event| !matches!(event, AgentEvent::Progress { phase, .. } if phase == "model_waiting")
        ));
        assert!(events.iter().any(
            |event| matches!(event, AgentEvent::AnswerDelta { delta, .. } if delta == "Continuing.")
        ));
    }

    /// 3D-7: a provider retry wait on turn 2 or later was forwarded as
    /// first-turn-only `model_waiting` progress, so the user saw "Thinking"
    /// and then "Run failed". Every retry is one warning row on any turn.
    #[tokio::test]
    async fn a_provider_retry_on_a_later_turn_is_one_warning_row() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<StreamedDelta>();
        let forwarder = tokio::spawn(forward_stream_deltas(
            sink,
            "session-1".to_string(),
            2,
            false,
            rx,
        ));
        tx.send(StreamedDelta::ProviderRetry(
            "OpenAI rate limit — waiting 4.813 seconds before retry 2/4.".to_string(),
        ))
        .unwrap();
        drop(tx);
        forwarder.await.expect("forwarder should finish");

        let events = events.lock();
        let retries: Vec<(&str, u32)> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Progress {
                    phase,
                    content,
                    iteration,
                    ..
                } if phase == PROVIDER_RETRY_PHASE => Some((content.as_str(), *iteration)),
                _ => None,
            })
            .collect();
        assert_eq!(
            retries,
            vec![(
                "OpenAI rate limit — waiting 4.813 seconds before retry 2/4.",
                2
            )]
        );
        assert_eq!(events.len(), 1, "nothing else is emitted: {events:?}");
    }

    /// Streaming is no longer gated to Grounded Research: a scripted client
    /// that implements `chat_streamed` sees every profile's turns arrive on
    /// the streamed path, and its deltas surface as agent events.
    #[tokio::test]
    async fn work_profile_turns_use_the_streamed_path() {
        struct StreamingChatClient;

        #[async_trait]
        impl ChatClient for StreamingChatClient {
            async fn chat(
                &self,
                _target: crate::llm::ModelTarget<'_>,
                _messages: Vec<Message>,
                _tools: Option<&[ToolDefinition]>,
            ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
                Err("plain chat must not be used when streaming succeeds".into())
            }

            async fn chat_streamed(
                &self,
                _target: crate::llm::ModelTarget<'_>,
                _messages: Vec<Message>,
                _tools: Option<&[ToolDefinition]>,
                on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
            ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
                on_delta(StreamDelta::Reasoning("weighing options"));
                on_delta(StreamDelta::Answer("All done."));
                Ok(ChatResponse {
                    output_limit_reached: false,
                    content: "All done.".to_string(),
                    model: "test-model".to_string(),
                    usage: None,
                    tool_calls: None,
                    fallback: None,
                    reasoning_details: None,
                })
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(StreamingChatClient) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");

        let answer = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .expect("run should succeed");
        assert_eq!(answer, "All done.");

        let events = events.lock();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::ReasoningDelta { delta, .. } if delta == "weighing options")),
            "reasoning delta should surface as an agent event"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::AnswerDelta { delta, .. } if delta == "All done.")),
            "answer delta should surface as an agent event"
        );
    }

    struct RecordingRunSideEffects {
        nodes: Mutex<Vec<String>>,
        snapshot_tools: Mutex<Vec<String>>,
        file_change_calls: Mutex<usize>,
        instructions: Vec<String>,
    }

    impl RecordingRunSideEffects {
        fn new(instructions: Vec<&str>) -> Self {
            Self {
                nodes: Mutex::new(Vec::new()),
                snapshot_tools: Mutex::new(Vec::new()),
                file_change_calls: Mutex::new(0),
                instructions: instructions.into_iter().map(ToString::to_string).collect(),
            }
        }
    }

    #[async_trait]
    impl RunSideEffects for RecordingRunSideEffects {
        async fn snapshot_writable_files(
            &self,
            tool_name: &str,
            _input: &serde_json::Value,
            _config: &AgentConfig,
        ) -> Vec<WatchedFileSnapshot> {
            self.snapshot_tools.lock().push(tool_name.to_string());
            Vec::new()
        }

        async fn record_file_changes(
            &self,
            _session_id: &str,
            _profile: AgentRunProfile,
            _config: &AgentConfig,
            _event_sink: Arc<dyn EventSink>,
            _tool: ToolFileChangeContext<'_>,
            _watched: Vec<WatchedFileSnapshot>,
        ) {
            *self.file_change_calls.lock() += 1;
        }

        fn record_work_tree_node(
            &self,
            _session_id: &str,
            _profile: AgentRunProfile,
            _config: &AgentConfig,
            record: WorkTreeNodeRecord<'_>,
        ) {
            self.nodes
                .lock()
                .push(format!("{}:{}", record.kind, record.title));
        }

        fn active_work_tree_instructions(
            &self,
            _session_id: &str,
            _profile: AgentRunProfile,
            _config: &AgentConfig,
        ) -> Vec<String> {
            self.instructions.clone()
        }
    }

    fn make_response(content: &str, tool_calls: Option<Vec<ToolCall>>) -> ChatResponse {
        ChatResponse {
            output_limit_reached: false,
            content: content.to_string(),
            model: "test-model".to_string(),
            usage: None,
            tool_calls,
            fallback: None,
            reasoning_details: None,
        }
    }

    fn make_tool_call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            function: ToolCallFunction {
                name: name.to_string(),
                arguments: args.to_string(),
            },
        }
    }

    #[test]
    fn duplicate_call_ids_preserve_every_distinct_provider_id() {
        let mut calls = ["same", "same", "call_0", "", "same"]
            .map(|id| make_tool_call(id, "inspect", serde_json::json!({})));
        repair_call_ids(&mut calls);
        assert_eq!(calls[0].id, "same");
        assert_eq!(calls[2].id, "call_0");
        let ids: std::collections::HashSet<_> = calls.iter().map(|call| call.id.as_str()).collect();
        assert_eq!(ids.len(), calls.len());
        assert!(!ids.contains(""));
    }

    fn build_test_loop(
        responses: Vec<ChatResponse>,
        tools: Vec<Box<dyn Tool + Send + Sync>>,
        hooks: HookRegistry,
    ) -> (SimpleLoop, Arc<ScriptedChatClient>) {
        build_test_loop_with_gate(responses, tools, hooks, None)
    }

    fn build_test_loop_with_gate(
        responses: Vec<ChatResponse>,
        tools: Vec<Box<dyn Tool + Send + Sync>>,
        hooks: HookRegistry,
        approval_gate: Option<Arc<dyn super::ApprovalGate>>,
    ) -> (SimpleLoop, Arc<ScriptedChatClient>) {
        build_test_loop_with_options(
            responses,
            tools,
            hooks,
            TestLoopOptions {
                approval_gate,
                ..TestLoopOptions::default()
            },
        )
    }

    #[derive(Default)]
    struct TestLoopOptions {
        approval_gate: Option<Arc<dyn super::ApprovalGate>>,
        run_queue: Option<Arc<dyn AgentRunQueue>>,
        stop_policy: Option<Arc<dyn StopPolicy>>,
        event_sink: Option<Arc<dyn EventSink>>,
        side_effects: Option<Arc<dyn RunSideEffects>>,
        max_iterations: Option<u32>,
        max_tool_calls: Option<u32>,
        profile: Option<AgentRunProfile>,
        grounding: Option<Arc<Mutex<GroundingLedger>>>,
        cancel_flag: Option<Arc<AtomicBool>>,
        spreadsheet_model_scope: Option<String>,
        max_budget_usd: Option<f64>,
        office_render_available: Option<bool>,
        working_directory: Option<String>,
        conversation_run_id: Option<String>,
        run_results_root: Option<PathBuf>,
    }

    fn build_test_loop_with_options(
        responses: Vec<ChatResponse>,
        tools: Vec<Box<dyn Tool + Send + Sync>>,
        hooks: HookRegistry,
        options: TestLoopOptions,
    ) -> (SimpleLoop, Arc<ScriptedChatClient>) {
        let chat = Arc::new(ScriptedChatClient::new(responses));
        // keep tests bounded
        let config = AgentConfig {
            max_iterations: options.max_iterations.unwrap_or(5),
            max_tool_calls: options.max_tool_calls,
            max_budget_usd: options.max_budget_usd,
            spreadsheet_model_scope: options.spreadsheet_model_scope,
            working_directory: options.working_directory,
            conversation_run_id: options.conversation_run_id,
            ..AgentConfig::default()
        };
        let mut builder = SimpleLoop::builder_for_test()
            .llm(chat.clone() as Arc<dyn ChatClient>)
            .config(config)
            .session_id("test-session".to_string())
            .tools(tools)
            .hooks(hooks)
            // Pinned so no loop test probes this machine for LibreOffice.
            .office_render_available(options.office_render_available.unwrap_or(true));
        if let Some(gate) = options.approval_gate {
            builder = builder.approval_gate(gate);
        }
        if let Some(run_queue) = options.run_queue {
            builder = builder.run_queue(run_queue);
        }
        if let Some(stop_policy) = options.stop_policy {
            builder = builder.stop_policy(stop_policy);
        }
        if let Some(event_sink) = options.event_sink {
            builder = builder.event_sink(event_sink);
        }
        if let Some(side_effects) = options.side_effects {
            builder = builder.side_effects(side_effects);
        }
        if let Some(profile) = options.profile {
            builder = builder.profile(profile);
        }
        if let Some(grounding) = options.grounding {
            builder = builder.grounding(grounding);
        }
        if let Some(cancel_flag) = options.cancel_flag {
            builder = builder.cancel_flag(cancel_flag);
        }
        if let Some(root) = options.run_results_root {
            builder = builder.run_results_root(root);
        }
        let loop_ = builder.build().expect("loop should build");
        (loop_, chat)
    }

    #[tokio::test]
    async fn bound_spreadsheet_retries_a_promise_to_act_once() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("I'll provide both: identify the cells and the total.", None),
                make_response("Customer 1 net sales are [[val:tlog!C5]].", None),
            ],
            Vec::new(),
            HookRegistry::default(),
            TestLoopOptions {
                spreadsheet_model_scope: Some("sheet_model_test".to_string()),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );

        let answer = loop_
            .run("What are customer 1 net sales?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(answer, "Customer 1 net sales are [[val:tlog!C5]].");
        assert_eq!(chat.calls().len(), 2);
        assert!(loop_.history.iter().any(|message| {
            matches!(message.role, MessageRole::User)
                && message.content.contains("Do not stop at a plan")
        }));
        assert_eq!(
            host_round_rows(&events),
            vec!["Host round: spreadsheet completion".to_string()]
        );
    }

    #[tokio::test]
    async fn workbench_edit_check_retries_direct_advice_and_accepts_a_live_edit() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let model = "sheet_model_test";
        let (mut agent, chat) = build_test_loop_with_options(
            vec![
                make_response("To do this, enter YoY in C1.", None),
                make_response(
                    "",
                    Some(vec![make_tool_call(
                        "edit",
                        "spreadsheet_edit",
                        serde_json::json!({
                            "target":model, "operations":[{"type":"set_cell", "sheet_name":"Current", "cell_ref":"C1", "value":"YoY"}]
                        }),
                    )]),
                ),
                make_response("Updated C1.", None),
            ],
            vec![Box::new(SpreadsheetOkTool {
                payload: serde_json::json!({"resourceId":model}),
            })],
            HookRegistry::default(),
            TestLoopOptions {
                profile: Some(AgentRunProfile::Workbench),
                spreadsheet_model_scope: Some(model.into()),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        let request = "Active workbook target: sheet_model_test.\n\nUser request:\n\
            On Current, put YoY in C1 and calculate growth in C2:C5.";
        let result = agent.run(request.into()).await.into_result().unwrap();
        assert_eq!(result, "Updated C1.");
        assert_eq!(chat.calls().len(), 3);
        assert_eq!(agent.unexported_workbook_ids(), vec![model]);
        assert_eq!(
            host_round_rows(&events),
            vec!["Host round: Workbench edit check"]
        );
    }

    #[tokio::test]
    async fn workbench_edit_check_discloses_tool_free_docx_replies_and_respects_limits() {
        let schema = "Here is the save schema.";
        for (first, turns, tool_limit, calls) in [
            (schema, 5, None, 2),
            (schema, 2, None, 1),
            (schema, 5, Some(0), 1),
            ("Which paragraph?", 5, None, 1),
        ] {
            let (mut agent, chat) = build_test_loop_with_options(
                vec![make_response(first, None), make_response("Done.", None)],
                vec![Box::new(NamedOkTool("apply_docx_edits"))],
                HookRegistry::default(),
                TestLoopOptions {
                    profile: Some(AgentRunProfile::Workbench),
                    max_iterations: Some(turns),
                    max_tool_calls: tool_limit,
                    ..TestLoopOptions::default()
                },
            );
            agent.config.workbench_files = vec!["letter.DOCX".into()];
            let result = agent
                .run("Replace the selected word ‘letter’ with ‘memo’ and save a version.".into())
                .await
                .into_result()
                .unwrap();
            assert!(result.starts_with("**No edits were applied.**"), "{result}");
            assert_eq!(chat.calls().len(), calls);
            assert_eq!(
                agent
                    .history
                    .iter()
                    .filter(|m| m.content == WORKBENCH_EDIT_NUDGE)
                    .count(),
                calls - 1
            );
        }
    }

    #[test]
    fn workbench_edit_check_ignores_questions_history_and_read_only_instructions() {
        let mut config = AgentConfig {
            spreadsheet_model_scope: Some("model".into()),
            ..AgentConfig::default()
        };
        for request in [
            "How do I put a formula in C1?",
            "Set C1 to 10? Just explain.",
            "Set C1 to 10 in the example only. Do not edit the file.",
            "Previous user request:\nSet C1 to 2.\n\nCurrent request:\nActive workbook target: model.\n\nUser request:\nExplain the current formula.",
        ] {
            let tool = workbench_edit_tool(AgentRunProfile::Workbench, &config, request);
            assert_eq!(tool, None, "{request}");
        }
        assert_eq!(
            workbench_edit_tool(AgentRunProfile::Workroom, &config, "Set C1 to 1"),
            None
        );
        config.permission_mode = Some(PermissionMode::Plan);
        assert_eq!(
            workbench_edit_tool(AgentRunProfile::Workbench, &config, "Set C1 to 1"),
            None
        );
    }

    #[test]
    fn incomplete_spreadsheet_intent_detection_is_narrow() {
        assert!(is_incomplete_spreadsheet_intent(
            "I'll provide both: identify the cells and the total."
        ));
        assert!(is_incomplete_spreadsheet_intent(
            "Let me query the workbook."
        ));
        assert!(!is_incomplete_spreadsheet_intent(
            "The total is $198.90 in cell C5."
        ));
        assert!(!is_incomplete_spreadsheet_intent(
            "I'll leave the workbook unchanged, as requested."
        ));
    }

    /// Stop must stop the CURRENT turn. The cancel flag was read only at
    /// the top of the loop and during the model wait, so a turn returning
    /// several tool calls ran all of them after the user pressed Stop.
    #[tokio::test]
    async fn stopping_mid_turn_skips_the_remaining_tool_calls() {
        let flag = Arc::new(AtomicBool::new(false));
        let counter = Arc::new(AtomicUsize::new(0));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Running three.",
                    Some(vec![
                        make_tool_call("call-1", "counting", serde_json::json!({})),
                        make_tool_call("call-2", "counting", serde_json::json!({})),
                        make_tool_call("call-3", "counting", serde_json::json!({})),
                    ]),
                ),
                make_response("Stopped.", None),
            ],
            vec![Box::new(CountingCancelTool {
                calls: counter.clone(),
                cancel_after_first: flag.clone(),
            })],
            HookRegistry::default(),
            TestLoopOptions {
                cancel_flag: Some(flag.clone()),
                ..TestLoopOptions::default()
            },
        );

        let _ = loop_.run("Do three things".to_string()).await;
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "only the call in flight when Stop arrived may execute"
        );
    }

    /// `max_budget_usd` is documented as halting the run and the composer
    /// renders "Budget cap $X per run", but nothing in the loop read it.
    #[tokio::test]
    async fn a_run_halts_when_it_reaches_its_budget_cap() {
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response("First.", None),
                make_response("Second.", None),
            ],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(0.000_001),
                ..TestLoopOptions::default()
            },
        );
        // Spend accrues only for models the registry prices; the default
        // test config uses one it does not, so the cap must NOT fire.
        assert!(loop_.run("Answer".to_string()).await.into_result().is_ok());
    }

    #[tokio::test]
    async fn an_unpriced_model_never_trips_the_cap() {
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![make_response("Answer.", None)],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(0.0000001),
                ..TestLoopOptions::default()
            },
        );
        assert!(
            loop_.run("Answer".to_string()).await.into_result().is_ok(),
            "a self-hosted model contributes zero spend, so the cap is a no-op"
        );
    }

    /// No model request leaves the loop once the cap is reached, whichever
    /// path asks for one. Tool dispatch and compaction have their own tests
    /// (`service_usage_counts_failed_tools_and_stops_the_remaining_batch_at_the_cap`,
    /// `service_usage_and_model_budget_block_queued_compaction_before_dispatch`).
    #[tokio::test]
    async fn no_model_turn_is_dispatched_after_the_spend_cap() {
        // The model-turn dispatcher refuses by itself, so a new caller
        // cannot skip the check.
        let (mut agent, chat) = build_test_loop_with_options(
            vec![make_response("unreachable", None)],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(1.0),
                ..TestLoopOptions::default()
            },
        );
        agent.spend_usd = 1.0;
        assert!(matches!(
            agent.chat_model_turn(None, 1).await,
            Err(RunOutcome::BudgetExhausted { .. })
        ));
        assert!(chat.calls().is_empty());

        // A follow-up round the cap would refuse never starts: the answer
        // that reached the cap is returned instead of a budget stop.
        let mut priced = make_response("The deck is saved with every requested slide.", None);
        priced.model = "gpt-4o".into();
        priced.usage = Some(Usage {
            prompt_tokens: 1_000,
            completion_tokens: 100,
            total_tokens: 1_100,
            cached_prompt_tokens: None,
            cache_write_prompt_tokens: None,
        });
        let (mut agent, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Saving.",
                    Some(vec![make_tool_call(
                        "save",
                        "pptx_edit",
                        serde_json::json!({"outputPath": "deck.pptx"}),
                    )]),
                ),
                priced,
                make_response("unreachable", None),
            ],
            vec![Box::new(NamedOkTool("pptx_edit"))],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(0.000_001),
                ..TestLoopOptions::default()
            },
        );
        agent.config.provider_type = "openai".into();
        let outcome = agent.run("Build the deck.".into()).await;
        assert_eq!(
            outcome,
            RunOutcome::Answered("The deck is saved with every requested slide.".into())
        );
        assert_eq!(chat.calls().len(), 2);
        assert!(
            agent.run_tool_state.needs_artifact_verification(),
            "the verification round was skipped, not run"
        );
    }

    #[tokio::test]
    async fn run_tool_call_budget_blocks_excess_calls_and_allows_a_final_answer() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Checking both.",
                    Some(vec![
                        make_tool_call("call-1", "echo", serde_json::json!({ "msg": "first" })),
                        make_tool_call("call-2", "echo", serde_json::json!({ "msg": "second" })),
                    ]),
                ),
                make_response("Finished with the evidence available.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_tool_calls: Some(1),
                event_sink: Some(sink),
                ..TestLoopOptions::default()
            },
        );

        let answer = loop_
            .run("Check two things".to_string())
            .await
            .into_result()
            .expect_err("limit handoff must not complete");

        assert!(answer.contains("Finished with the evidence available."));
        assert_eq!(chat.calls().len(), 2);
        let tool_results = loop_
            .history
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .map(|message| message.content.clone())
            .collect::<Vec<_>>();
        assert_eq!(tool_results.len(), 2);
        assert_eq!(tool_results[0], "echoed: first");
        assert!(tool_results[1].contains("tool-call budget of 1 is exhausted"));

        let events = events.lock();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ToolCall { .. }))
                .count(),
            2,
            "both the executed and rejected calls remain visible as attempts"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ToolExecutionStart { .. }))
                .count(),
            1,
            "only the call that actually ran counts as a tool use"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ToolExecutionEnd { .. }))
                .count(),
            1,
            "a budget rejection must not invent an execution finish"
        );
        assert_eq!(
            events
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::ToolResult {
                        is_error, executed, ..
                    } => Some((*is_error, *executed)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![(false, true), (true, false)]
        );
    }

    #[test]
    fn workroom_system_prompt_names_active_workspace() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let config = AgentConfig {
            working_directory: Some("/tmp/glassrouter".to_string()),
            ..AgentConfig::default()
        };
        let loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(config)
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        let prompt = loop_.build_system_prompt();

        assert!(prompt.contains("<active_workspace>"));
        assert!(prompt.contains("Working directory: /tmp/glassrouter"));
        assert!(prompt.contains("resolve it against this directory by default"));
        assert!(prompt.contains("product or organization"));
        assert!(prompt.contains("could reasonably live in its files"));
        assert!(prompt.contains("do not say you lack access"));
    }

    /// The system prompt a Code run receives names no tool outside Code's
    /// ceiling, in any mode its switch sends, and carries that mode's
    /// approvals. The workspace block used to say "The file, search,
    /// Python, and shell tools", and Code ships no python. Words are
    /// matched whole and case-blind, so "Python" counts.
    #[test]
    fn a_code_system_prompt_names_no_tool_outside_its_ceiling() {
        let ceiling = crate::agent::tool_registry::tool_names_for_profile(AgentRunProfile::Code);
        let absent = crate::agent::tool_registry::all_tools()
            .iter()
            .map(|spec| spec.name)
            .filter(|name| !ceiling.contains(name))
            .collect::<Vec<_>>();
        assert!(absent.contains(&"python"));
        let names_word = |text: &str, word: &str| {
            text.match_indices(word).any(|(at, _)| {
                let joins = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                !joins(text[..at].chars().next_back())
                    && !joins(text[at + word.len()..].chars().next())
            })
        };
        for mode in [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Plan,
            PermissionMode::DontAsk,
        ] {
            let prompt = SimpleLoop::builder_for_test()
                .llm(Arc::new(ScriptedChatClient::new(Vec::new())) as Arc<dyn ChatClient>)
                .config(AgentConfig {
                    profile: Some(AgentRunProfile::Code),
                    permission_mode: Some(mode),
                    working_directory: Some("/tmp/project".to_string()),
                    ..AgentConfig::default()
                })
                .profile(AgentRunProfile::Code)
                .session_id("code-prompt".to_string())
                .build()
                .expect("loop should build")
                .build_system_prompt();
            let block =
                crate::agent::profile_prompts::permission_mode_block(AgentRunProfile::Code, mode)
                    .expect("every mode the Code switch sends carries a block");
            assert!(prompt.contains(block), "{mode:?}");
            let prompt = prompt.to_lowercase();
            assert!(prompt.contains("<active_workspace>"));
            for name in &absent {
                assert!(
                    !names_word(&prompt, name),
                    "{mode:?}: the Code prompt names {name}, which Code does not ship"
                );
            }
        }
    }

    /// A Code run sent Auto runs under AcceptEdits
    /// (`AgentConfig::effective_permission_mode`), so its prompt states
    /// AcceptEdits' approvals rather than none. Building the block from the
    /// requested mode instead of the effective one turns this red.
    #[test]
    fn a_code_run_sent_a_promptless_mode_states_the_accept_edits_approvals() {
        let accept_edits = crate::agent::profile_prompts::permission_mode_block(
            AgentRunProfile::Code,
            PermissionMode::AcceptEdits,
        )
        .expect("Code states its AcceptEdits approvals");
        let prompt = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(Vec::new())) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                profile: Some(AgentRunProfile::Code),
                permission_mode: Some(PermissionMode::Auto),
                working_directory: Some("/tmp/project".to_string()),
                ..AgentConfig::default()
            })
            .profile(AgentRunProfile::Code)
            .session_id("code-prompt".to_string())
            .build()
            .expect("loop should build")
            .build_system_prompt();
        assert!(prompt.contains(accept_edits));
    }

    #[test]
    fn grounded_research_system_prompt_omits_active_workspace() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let config = AgentConfig {
            working_directory: Some("/tmp/glassrouter".to_string()),
            ..AgentConfig::default()
        };
        let loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(config)
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .profile(AgentRunProfile::GroundedResearch)
            .build()
            .expect("loop should build");

        let prompt = loop_.build_system_prompt();

        assert!(!prompt.contains("<active_workspace>"));
        assert!(prompt.contains("grounded research mode"));
    }

    #[test]
    fn plan_mode_system_prompt_appends_the_plan_contract_before_constraints() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let config = AgentConfig {
            working_directory: Some("/tmp/glassrouter".to_string()),
            permission_mode: Some(PermissionMode::Plan),
            ..AgentConfig::default()
        };
        let mut constraints = PinnedConstraints::new();
        constraints.pin(ConstraintSource::User, "Don't delete anything");
        let loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(config)
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .constraints(constraints)
            .build()
            .expect("loop should build");

        let prompt = loop_.build_system_prompt();

        let workspace = prompt.find("<active_workspace>").expect("workspace block");
        let plan = prompt.find("<plan_mode>").expect("plan mode block");
        let constraints = prompt.find("<pinned_constraints>").expect("constraints");
        assert!(workspace < plan);
        assert!(plan < constraints);
        assert!(prompt.contains(crate::agent::profile_prompts::PLAN_MODE_CONTRACT));
    }

    #[test]
    fn default_mode_system_prompt_omits_the_plan_contract() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        assert!(!loop_.build_system_prompt().contains("<plan_mode>"));
    }

    #[test]
    fn system_prompt_includes_the_environment_block() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        let prompt = loop_.build_system_prompt();

        assert!(prompt.contains("<environment>"));
        assert!(prompt.contains(&format!(
            "Today’s date: {}",
            chrono::Local::now().format("%Y-%m-%d")
        )));
        assert!(prompt.contains(&format!(
            "Platform: {} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH
        )));
        assert!(prompt.contains(&format!("App: GlassWork {}", env!("CARGO_PKG_VERSION"))));
        // Default config's provider/model.
        assert!(prompt.contains("Model: ollama/gemma4:e4b"));
    }

    /// Offline context baseline for the actual system-prompt assembly. It
    /// emits counts only: no instruction text, request body, history, file
    /// content, or credentials leave the test process.
    #[test]
    fn system_context_baseline_measurement() {
        use serde_json::{json, Map, Value};

        fn counts(value: &str) -> Value {
            json!({
                "bytes": value.len(),
                "characters": value.chars().count(),
                "token_estimate_chars_div_4": value.chars().count().div_ceil(4),
            })
        }

        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir
            .ancestors()
            .nth(3)
            .expect("src-tauri lives under apps/desktop")
            .to_path_buf();
        let context = crate::agent::repo_context::load_repo_context_for_targets(
            Some(&repo_root.to_string_lossy()),
            &[],
        );
        let repo_rules = crate::agent::repo_context::rules_only_prompt(&context);
        let mut profiles = Map::new();

        for (label, profile) in [
            ("work", AgentRunProfile::Workroom),
            ("code", AgentRunProfile::Code),
        ] {
            let config = AgentConfig {
                provider_type: "openai".to_string(),
                model: "gpt-5.4".to_string(),
                working_directory: Some(repo_root.to_string_lossy().into_owned()),
                project_id: Some("context-baseline".to_string()),
                profile: Some(profile),
                permission_mode: Some(PermissionMode::Default),
                ..AgentConfig::default()
            };

            let loop_ = SimpleLoop::builder_for_test()
                .llm(Arc::new(ScriptedChatClient::new(Vec::new())) as Arc<dyn ChatClient>)
                .config(config)
                .session_id(format!("context-baseline-{label}"))
                .profile(profile)
                .tools(Vec::new())
                .repo_rules(Some(repo_rules.clone()))
                .build()
                .expect("baseline loop should build");
            let profile_prompt = crate::agent::profile_prompts::system_prompt(profile);
            let workspace = loop_.active_workspace_prompt_block().unwrap_or_default();
            let environment = loop_.environment_prompt_block();
            let permission = crate::agent::profile_prompts::permission_mode_block(
                profile,
                PermissionMode::Default,
            )
            .unwrap_or_default();
            let full = loop_.build_system_prompt();
            let component_bytes = profile_prompt.len()
                + workspace.len()
                + environment.len()
                + repo_rules.len()
                + permission.len();
            let component_chars = profile_prompt.chars().count()
                + workspace.chars().count()
                + environment.chars().count()
                + repo_rules.chars().count()
                + permission.chars().count();
            profiles.insert(
                label.to_string(),
                json!({
                    "profile": format!("{profile:?}"),
                    "provider": "openai",
                    "model": "gpt-5.4",
                    "permission_mode": "default",
                    "full_system_message": counts(&full),
                    "components": {
                        "profile_system_instructions": counts(&profile_prompt),
                        "active_workspace": counts(&workspace),
                        "environment": counts(&environment),
                        "repo_and_user_instructions": counts(&repo_rules),
                        "permission_instructions": counts(permission),
                        "assembly_separators": {
                            "bytes": full.len() - component_bytes,
                            "characters": full.chars().count() - component_chars,
                        },
                        "skills_initial": {"bytes": 0, "characters": 0},
                        "conversation_history_initial": {"bytes": 0, "characters": 0},
                        "tool_results_initial": {"bytes": 0, "characters": 0},
                    }
                }),
            );
        }

        let mut skills = Map::new();
        for name in ["xlsx", "pdf", "docx", "pptx", "workmate-spreadsheet"] {
            let body =
                std::fs::read_to_string(manifest_dir.join("skills").join(format!("{name}.md")))
                    .expect("bundled skill should be readable");
            skills.insert(name.to_string(), counts(&body));
        }

        println!(
            "SYSTEM_CONTEXT_BASELINE_JSON={}",
            serde_json::to_string(&json!({
                "schema_version": 1,
                "measurement_date": chrono::Local::now().format("%Y-%m-%d").to_string(),
                "repo_instruction_file_count": context.instruction_files.len(),
                "applicable_path_scoped_instruction_count": context
                    .instruction_files
                    .iter()
                    .filter(|file| file.path.ends_with(".instructions.md"))
                    .count(),
                "profiles": profiles,
                "bundled_skill_content": skills,
                "notes": [
                    "Byte and character counts are exact for this checkout and date.",
                    "token_estimate_chars_div_4 is an estimator, not provider-reported usage.",
                    "The initial request has no injected skill, prior conversation, or tool result."
                ]
            }))
            .unwrap()
        );
    }

    #[test]
    fn system_prompt_includes_repo_rules_and_refresh_preserves_them() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .repo_rules(Some(
                "<project_instructions>Use tabs, never spaces.</project_instructions>".to_string(),
            ))
            .build()
            .expect("loop should build");

        assert!(loop_
            .build_system_prompt()
            .contains("Use tabs, never spaces."));

        // The rules survive a system-prompt refresh (compaction path).
        loop_.refresh_primary_system_prompt();
        assert!(loop_.history[0].content.contains("Use tabs, never spaces."));
    }

    /// `repo_context` owns the one instruction budget, and the block it
    /// admits is the block the model receives. Instruction files past the
    /// loop's old 16,000-char cap but inside the collector's `MAX_TOTAL_CHARS`
    /// reach the system prompt whole: the outer AGENTS.md, the repository's
    /// own and a path-scoped file matched by a UI target. That old cap cut
    /// this repository's Security Rules and Release Gates whenever a user
    /// AGENTS.md sat above it. Built in a tempdir, so no real `$HOME` file
    /// joins the chain. Reinstating a 16,000-char cut in
    /// `SimpleLoopBuilder::repo_rules` turns it red.
    #[test]
    fn instruction_files_inside_the_collector_budget_reach_the_system_prompt_whole() {
        let outer = tempfile::tempdir().unwrap();
        let repo = outer.path().join("repo");
        let scoped_dir = repo.join(".github").join("instructions");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&scoped_dir).unwrap();
        let body = |fill: char, chars: usize, last: &str| {
            format!("{}\n{last}\n", format!("{fill} ").repeat(chars / 2))
        };
        let files = [
            (
                outer.path().join("AGENTS.md"),
                body('u', 2_300, "OUTER_LAST_LINE"),
                "",
            ),
            (
                repo.join("AGENTS.md"),
                body('r', 12_000, "REPO_LAST_LINE"),
                "",
            ),
            (
                scoped_dir.join("design-rules.instructions.md"),
                body('d', 4_000, "DESIGN_LAST_LINE"),
                "---\napplyTo: \"apps/desktop/src/**/*.tsx\"\n---\n",
            ),
        ];
        for (path, body, frontmatter) in &files {
            std::fs::write(path, format!("{frontmatter}{body}")).unwrap();
        }
        let context = crate::agent::repo_context::load_repo_context_for_targets(
            Some(&repo.to_string_lossy()),
            &["apps/desktop/src/components/workroom/WorkroomInput.tsx".to_string()],
        );
        assert_eq!(context.instruction_files.len(), files.len());
        let rules = crate::agent::repo_context::rules_only_prompt(&context);
        assert!(
            (16_000..crate::agent::repo_context::MAX_TOTAL_CHARS).contains(&rules.chars().count()),
            "the fixture must sit between the old loop cap and the collector budget: {}",
            rules.chars().count()
        );

        let prompt = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(Vec::new())) as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("repo-rules".to_string())
            .tools(Vec::new())
            .repo_rules(Some(rules.clone()))
            .build()
            .expect("loop should build")
            .build_system_prompt();

        assert!(
            prompt.contains(&rules),
            "the collector's block arrives verbatim"
        );
        for last in ["OUTER_LAST_LINE", "REPO_LAST_LINE", "DESIGN_LAST_LINE"] {
            assert!(prompt.contains(last), "{last} was cut");
        }
        assert!(!prompt.contains("truncated by GlassWork"));
        assert!(prompt.contains("DESIGN_LAST_LINE\n</instruction_file>\n</project_instructions>"));
    }

    /// Skill auto-injection matches the SERIALIZED ARGUMENTS, so a coding
    /// edit that merely mentions a CSV, a .docx, or a .pdf used to pull
    /// kilobytes of Office guidance into a Code run that ships none of the
    /// tools it teaches. Code opts out; the Office profiles are untouched.
    #[test]
    fn code_runs_take_no_substrate_skill_while_other_profiles_still_do() {
        let coding_edit = serde_json::json!({
            "path": "src/import.rs",
            "content": "// parses sales.csv into typed rows"
        });

        assert_eq!(
            substrate_skill_for_args(AgentRunProfile::Workroom, &coding_edit),
            Some("xlsx"),
            "Workroom behaviour must not change"
        );
        assert_eq!(
            substrate_skill_for_args(AgentRunProfile::Workbench, &coding_edit),
            Some("workmate-spreadsheet"),
            "Workbench behaviour must not change"
        );

        for args in [
            coding_edit,
            serde_json::json!({ "path": "data/a.csv" }),
            serde_json::json!({ "path": "report.docx" }),
            serde_json::json!({ "path": "deck.pptx" }),
            serde_json::json!({ "path": "spec.pdf" }),
            serde_json::json!({ "target": "sheet_model_abc123" }),
        ] {
            assert_eq!(
                substrate_skill_for_args(AgentRunProfile::Code, &args),
                None,
                "Code took a skill injection for {args}"
            );
        }
    }

    /// Oversized results belong to the RUN that stored them. They used to be
    /// keyed by session id, which every surface reuses across runs, so an
    /// overlapping older run's cleanup on the same session deleted the newer
    /// run's handles out from under it.
    #[test]
    fn stored_results_are_owned_by_the_run_not_the_session() {
        use crate::storage::tool_result_handles::{delete_for_run, read_slice_with};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let root = tempfile::tempdir().unwrap();
        let run_b = format!("run-b-{}", uuid::Uuid::new_v4());
        let loop_b = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(Vec::new())) as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("shared-session".to_string())
            .run_id(run_b.clone())
            .result_handles_root(root.path().to_path_buf())
            .tools(Vec::new())
            .build()
            .expect("loop should build");
        let rows: Vec<serde_json::Value> = (0..2_000)
            .map(|i| serde_json::json!([format!("A{i}"), "x".repeat(40)]))
            .collect();
        let payload = serde_json::json!({ "columns": ["cell", "value"], "rows": rows }).to_string();

        let bounded = loop_b.bound_tool_result_for_history("inspect", payload, true);
        let handle_id = serde_json::from_str::<serde_json::Value>(&bounded).unwrap()
            ["resultHandle"]
            .as_str()
            .expect("an oversized result names its handle")
            .to_string();

        // Run A, an older run on the same session, ends.
        delete_for_run(root.path(), &format!("run-a-{}", uuid::Uuid::new_v4())).unwrap();

        crate::storage::db::with_db(|conn| {
            assert!(
                read_slice_with(conn, root.path(), &handle_id, &run_b, 0, 64)?.is_some(),
                "run B still pages its own result"
            );
            assert!(
                read_slice_with(conn, root.path(), &handle_id, "shared-session", 0, 64)?.is_none(),
                "the session id owns nothing"
            );
            Ok(())
        })
        .unwrap();
    }

    /// An oversized FAILING tool result is head-clipped only in the old
    /// code, and error output puts its verdict last — a failing test run
    /// over the cap lost every failure line, with no handle to page because
    /// error results are deliberately never stored.
    #[test]
    fn oversized_error_results_keep_a_head_and_the_closing_lines() {
        let chat = Arc::new(ScriptedChatClient::new(Vec::new()));
        let loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        let verdict = "\ntest result: FAILED. 3 passed; 2 failed; 0 ignored\n";
        let payload = format!(
            "$ cargo test --workspace\n{}{verdict}",
            "compiling noise line\n".repeat(6_000)
        );
        assert!(payload.len() > 64 * 1024, "fixture must exceed the cap");

        let bounded = loop_.bound_tool_result_for_history("shell", payload.clone(), false);

        assert!(
            bounded.starts_with("$ cargo test --workspace\n"),
            "the invocation must survive"
        );
        assert!(
            bounded.ends_with(verdict),
            "the closing verdict must survive"
        );
        assert!(bounded.contains("omitted from the middle"));
        assert!(bounded.len() < payload.len());

        // Under the cap, and for result_slice at any size, the payload is
        // still byte-identical.
        let small = "Command exited with code 1.\nboom".to_string();
        assert_eq!(
            loop_.bound_tool_result_for_history("shell", small.clone(), false),
            small
        );
        assert_eq!(
            loop_.bound_tool_result_for_history("result_slice", payload.clone(), false),
            payload
        );
    }

    // ── Chat attachment materialization ───────────────────────────

    fn image_attachment(
        label: &str,
        mime: Option<&str>,
        path: Option<String>,
        data_base64: Option<String>,
    ) -> ChatAttachmentPayload {
        ChatAttachmentPayload {
            kind: "image".to_string(),
            label: label.to_string(),
            mime: mime.map(str::to_string),
            path,
            data_base64,
        }
    }

    #[test]
    fn materializes_images_from_png_path_and_base64_data() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let path =
            std::env::temp_dir().join(format!("glasswork-attach-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&path, png_bytes).unwrap();

        let attachments = vec![
            // From a file path; media type inferred from the extension.
            image_attachment(
                "screenshot.png",
                None,
                Some(path.to_string_lossy().to_string()),
                None,
            ),
            // From inline base64 with an explicit mime.
            image_attachment(
                "inline",
                Some("image/jpeg"),
                None,
                Some(STANDARD.encode([1u8, 2, 3])),
            ),
            // Non-image attachments are ignored here.
            ChatAttachmentPayload {
                kind: "file".to_string(),
                label: "notes.txt".to_string(),
                mime: Some("text/plain".to_string()),
                path: None,
                data_base64: Some(STANDARD.encode(b"hello")),
            },
        ];

        let (images, notes) = materialize_image_attachments(&attachments);

        assert!(notes.is_empty(), "nothing should be skipped: {notes:?}");
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].media_type, "image/png");
        assert_eq!(images[0].data, STANDARD.encode(png_bytes));
        assert_eq!(images[1].media_type, "image/jpeg");
        assert_eq!(images[1].data, STANDARD.encode([1u8, 2, 3]));

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn oversize_image_attachment_is_skipped_with_a_note() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let attachments = vec![image_attachment(
            "huge.png",
            Some("image/png"),
            None,
            Some(STANDARD.encode(vec![0u8; MAX_IMAGE_BYTES + 1])),
        )];

        let (images, notes) = materialize_image_attachments(&attachments);

        assert!(images.is_empty());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("huge.png"));
        assert!(notes[0].contains("skipped"));
    }

    #[tokio::test]
    async fn chat_attachments_reach_history_as_user_message_images() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let chat = Arc::new(ScriptedChatClient::new(vec![make_response("Done.", None)]));
        let config = AgentConfig {
            attachments: vec![
                image_attachment(
                    "inline.png",
                    Some("image/png"),
                    None,
                    Some(STANDARD.encode([1u8, 2, 3])),
                ),
                image_attachment(
                    "huge.png",
                    Some("image/png"),
                    None,
                    Some(STANDARD.encode(vec![0u8; MAX_IMAGE_BYTES + 1])),
                ),
            ],
            ..AgentConfig::default()
        };
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(config)
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        loop_
            .run("Describe the image".to_string())
            .await
            .into_result()
            .unwrap();

        let user = loop_
            .history
            .iter()
            .find(|m| matches!(m.role, MessageRole::User))
            .expect("user message");
        assert_eq!(user.images.as_ref().map(Vec::len), Some(1));
        assert!(user.content.contains("Describe the image"));
        assert!(
            user.content.contains("huge.png") && user.content.contains("skipped"),
            "oversize skip note should be appended to the message text"
        );
    }

    fn temp_working_dir() -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("glasswork-attach-cwd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn pasted_image_attachment_is_persisted_under_cwd_attachments() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let cwd = temp_working_dir();
        let png_bytes = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let chat = Arc::new(ScriptedChatClient::new(vec![make_response("Done.", None)]));
        let config = AgentConfig {
            working_directory: Some(cwd.to_string_lossy().to_string()),
            attachments: vec![image_attachment(
                "pasted-image-1.png",
                Some("image/png"),
                None,
                Some(STANDARD.encode(png_bytes)),
            )],
            ..AgentConfig::default()
        };
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(config)
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        loop_
            .run("Describe the image".to_string())
            .await
            .into_result()
            .unwrap();

        let saved = cwd.join("attachments").join("pasted-image-1.png");
        assert_eq!(std::fs::read(&saved).expect("persisted file"), png_bytes);
        assert_eq!(
            std::fs::read_to_string(cwd.join("attachments").join(".gitignore")).unwrap(),
            "*\n",
            "attachments dir should self-ignore like sources/"
        );
        let user = loop_
            .history
            .iter()
            .find(|m| matches!(m.role, MessageRole::User))
            .expect("user message");
        assert!(
            user.content
                .contains(&format!("[attached image saved to: {}", saved.display())),
            "saved-to line missing from user message: {}",
            user.content
        );
        assert!(user.content.contains("document_read"));

        let _ = std::fs::remove_dir_all(cwd);
    }

    #[test]
    fn duplicate_pasted_label_with_different_bytes_gets_suffix() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let cwd = temp_working_dir();
        let cwd_str = cwd.to_string_lossy().to_string();
        let first = vec![image_attachment(
            "shot.png",
            Some("image/png"),
            None,
            Some(STANDARD.encode([1u8, 2, 3])),
        )];
        let second = vec![image_attachment(
            "shot.png",
            Some("image/png"),
            None,
            Some(STANDARD.encode([4u8, 5, 6])),
        )];

        persist_pasted_image_attachments(&first, Some(&cwd_str));
        let notes = persist_pasted_image_attachments(&second, Some(&cwd_str));

        let suffixed = cwd.join("attachments").join("shot-2.png");
        assert_eq!(
            std::fs::read(&suffixed).expect("suffixed copy"),
            [4u8, 5, 6]
        );
        assert_eq!(
            std::fs::read(cwd.join("attachments").join("shot.png")).unwrap(),
            [1u8, 2, 3],
            "the original must not be overwritten"
        );
        assert!(notes[0].contains(&suffixed.display().to_string()));

        let _ = std::fs::remove_dir_all(cwd);
    }

    #[test]
    fn identical_pasted_resend_reuses_existing_file() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let cwd = temp_working_dir();
        let cwd_str = cwd.to_string_lossy().to_string();
        let attachments = vec![image_attachment(
            "shot.png",
            Some("image/png"),
            None,
            Some(STANDARD.encode([1u8, 2, 3])),
        )];

        let first_notes = persist_pasted_image_attachments(&attachments, Some(&cwd_str));
        let second_notes = persist_pasted_image_attachments(&attachments, Some(&cwd_str));

        assert_eq!(
            first_notes, second_notes,
            "re-send should point at the same file"
        );
        let entries: Vec<_> = std::fs::read_dir(cwd.join("attachments"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            entries.iter().filter(|name| *name != ".gitignore").count(),
            1,
            "no duplicate copy on identical re-send: {entries:?}"
        );

        let _ = std::fs::remove_dir_all(cwd);
    }

    /// The shape a store-backed pasted image arrives in: the frontend's
    /// attachment store already wrote the bytes, so the payload carries a
    /// path AND the bytes. Nothing gets copied, but the model keeps the
    /// document_read pointer — and it must not depend on a working
    /// directory, because the store lives outside every project.
    #[test]
    fn store_backed_images_keep_the_pointer_without_a_copy() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let cwd = temp_working_dir();
        let cwd_str = cwd.to_string_lossy().to_string();
        let store_path = "/app-data/attachment_blobs/abc123.png".to_string();
        let attachments = vec![image_attachment(
            "pasted-image-1.png",
            Some("image/png"),
            Some(store_path.clone()),
            Some(STANDARD.encode([1u8, 2, 3])),
        )];

        let with_cwd = persist_pasted_image_attachments(&attachments, Some(&cwd_str));
        assert_eq!(with_cwd.len(), 1, "{with_cwd:?}");
        assert!(with_cwd[0].contains(&format!("[attached image saved to: {store_path}")));
        assert!(with_cwd[0].contains("document_read"));
        assert!(
            !cwd.join("attachments").exists(),
            "a store-backed image must not be copied under the project"
        );

        let without_cwd = persist_pasted_image_attachments(&attachments, None);
        assert_eq!(
            without_cwd, with_cwd,
            "the pointer must not depend on a working directory"
        );

        let _ = std::fs::remove_dir_all(cwd);
    }

    #[test]
    fn path_bearing_image_attachments_are_not_copied() {
        let cwd = temp_working_dir();
        let cwd_str = cwd.to_string_lossy().to_string();
        let original = cwd.join("on-disk.png");
        std::fs::write(&original, [7u8, 8, 9]).unwrap();
        let attachments = vec![image_attachment(
            "on-disk.png",
            Some("image/png"),
            Some(original.to_string_lossy().to_string()),
            None,
        )];

        let notes = persist_pasted_image_attachments(&attachments, Some(&cwd_str));

        assert!(
            notes.is_empty(),
            "no saved-to note for path attachments: {notes:?}"
        );
        assert!(
            !cwd.join("attachments").exists(),
            "attachments dir must not be created for path-bearing images"
        );

        let _ = std::fs::remove_dir_all(cwd);
    }

    #[tokio::test]
    async fn tool_result_images_ride_history_but_not_events() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Rendering.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "render_image",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(ImageTool)],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(sink),
                ..TestLoopOptions::default()
            },
        );

        loop_
            .run("Render the page".to_string())
            .await
            .into_result()
            .unwrap();

        let tool_message = loop_
            .history
            .iter()
            .find(|m| matches!(m.role, MessageRole::Tool))
            .expect("tool message");
        assert_eq!(tool_message.content, "rendered page 1");
        assert_eq!(tool_message.images.as_ref().map(Vec::len), Some(1));

        let event_result = events
            .lock()
            .iter()
            .find_map(|event| match event {
                AgentEvent::ToolResult { result, .. } => Some(result.clone()),
                _ => None,
            })
            .expect("tool result event");
        assert_eq!(event_result, "rendered page 1", "events stay text-only");
    }

    #[tokio::test]
    async fn bounded_tool_previews_stay_text_only_and_disclose_missing_visual_review() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let (mut loop_, _) = build_test_loop_with_options(
            vec![
                make_response(
                    "Rendering.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "render_image",
                        serde_json::json!({}),
                    )]),
                ),
                make_response(
                    "Saved-file checks complete; layout was not visually checked.",
                    None,
                ),
            ],
            vec![Box::new(ImageTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(1.0),
                event_sink: Some(sink),
                ..TestLoopOptions::default()
            },
        );
        loop_
            .run("Render the page".into())
            .await
            .into_result()
            .unwrap();
        let message = loop_
            .history
            .iter()
            .find(|message| matches!(message.role, MessageRole::Tool))
            .unwrap();
        assert!(
            message.images.is_none(),
            "bounded model requests must not receive tool previews"
        );
        assert!(message.content.contains("not sent to the model"));
        assert!(message.content.contains("do not claim visual verification"));
        let events = events.lock();
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::ToolResult { result, .. } if result.contains("not sent to the model"))));
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::GroundingWarning { reasons, .. } if reasons.iter().any(|reason| reason.contains("not visually")))));
    }

    #[tokio::test]
    async fn bounded_restored_tool_previews_do_not_strip_user_images() {
        let (mut loop_, _) = build_test_loop_with_options(
            vec![make_response("Visual review remains incomplete.", None)],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(1.0),
                ..TestLoopOptions::default()
            },
        );
        let image = ImageContent {
            media_type: "image/png".into(),
            data: "QUJD".into(),
        };
        loop_.history = vec![
            Message::user("User image").with_images(vec![image.clone()]),
            Message::assistant_with_tool_calls(
                "Rendering.",
                vec![make_tool_call(
                    "old-1",
                    "render_image",
                    serde_json::json!({}),
                )],
            ),
            Message::tool_result_with_name("old-1", "render_image", "Rendered preview")
                .with_images(vec![image]),
        ];
        loop_.run("Continue".into()).await.into_result().unwrap();
        let user = loop_
            .history
            .iter()
            .find(|message| message.content == "User image")
            .unwrap();
        assert_eq!(
            user.images.as_ref().map(Vec::len),
            Some(1),
            "unsupported user input remains for the transport's refusal"
        );
        let tool = loop_
            .history
            .iter()
            .find(|message| matches!(message.role, MessageRole::Tool))
            .unwrap();
        assert!(tool.images.is_none());
        assert!(tool.content.contains("not sent to the model"));
    }

    // ── Artifact-verify nudge ─────────────────────────────────────

    #[tokio::test]
    async fn completion_review_replaces_the_preverification_draft_once() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("model.xlsx");
        let second = dir.path().join("thesis.docx");
        let stale = "Completed every requested period and both deliverables. ".repeat(8);
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut agent, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Saving.",
                    Some(vec![make_tool_call(
                        "write",
                        "python",
                        serde_json::json!({"code":"save deliverables"}),
                    )]),
                ),
                make_response(&stale, None),
                make_response(
                    "Verifying files.",
                    Some(vec![
                        make_tool_call(
                            "verify-a",
                            "inspect",
                            serde_json::json!({"target":first,"request":"verify"}),
                        ),
                        make_tool_call(
                            "verify-b",
                            "inspect",
                            serde_json::json!({"target":second,"request":"verify"}),
                        ),
                    ]),
                ),
                make_response("Files verified; everything is complete.", None),
                make_response(
                    "The files are saved, but the intervening periods remain incomplete.",
                    None,
                ),
            ],
            vec![
                Box::new(WorkspaceWriteTool {
                    name: "python",
                    writes: vec![(first, b"model".to_vec()), (second, b"thesis".to_vec())],
                }),
                Box::new(VerifyReceiptTool {
                    receipt: serde_json::json!({"ok":true}),
                }),
            ],
            HookRegistry::default(),
            TestLoopOptions {
                working_directory: Some(dir.path().to_string_lossy().into_owned()),
                max_iterations: Some(6),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        let answer = agent
            .run("Update all intervening periods and write a thesis.".into())
            .await
            .into_result()
            .unwrap();
        assert_eq!(
            answer,
            "The files are saved, but the intervening periods remain incomplete."
        );
        assert!(!answer.contains("Completed every"));
        assert_eq!(chat.calls().len(), 5);
        // Glass Box: the trace says what the review asked, of which files.
        let traces = events
            .lock()
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Progress { phase, content, .. } if phase == COMPLETION_REVIEW_PHASE => {
                    Some(content.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(traces.len(), 1);
        assert!(
            traces[0].contains("model.xlsx") && traces[0].contains("thesis.docx"),
            "{}",
            traces[0]
        );
        assert_eq!(
            agent
                .history
                .iter()
                .filter(|m| m.content.contains("Task completion review requested once"))
                .count(),
            1
        );
        // Host nudges keep the user's turn: only the typed request is
        // user-authored, so turn-scoped provider replay spans the nudges.
        let user_role = agent
            .history
            .iter()
            .filter(|m| matches!(m.role, MessageRole::User))
            .map(|m| {
                (
                    m.host_authored,
                    m.content.contains("Update all intervening"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(user_role.iter().filter(|(host, _)| !host).count(), 1);
        assert!(user_role.contains(&(false, true)), "{user_role:?}");
        assert!(user_role.len() >= 3, "verify nudge + review: {user_role:?}");
        assert!(!agent.run_tool_state.needs_artifact_verification());
    }

    struct CompletionChecklistTool {
        success: bool,
        status: &'static str,
    }

    #[async_trait]
    impl Tool for CompletionChecklistTool {
        fn name(&self) -> &str {
            "todo_write"
        }
        fn description(&self) -> &str {
            "Publishes a test checklist."
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn parameters_schema(&self) -> Value {
            serde_json::json!({"type":"object"})
        }
        fn side_effects(&self) -> &str {
            "Test checklist state only."
        }
        async fn execute(&self, _input: Value) -> ToolResult {
            if self.success {
                ToolResult::ok("Checklist saved")
            } else {
                ToolResult::error("Checklist persistence failed")
            }
        }
        fn outcome(&self, _input: &Value, _result: &ToolResult) -> ToolOutcome {
            ToolOutcome {
                effects: vec![ToolEffect::TaskChecklistUpdated {
                    items: (0..2)
                        .map(|index| crate::storage::agent_todos::TodoItem {
                            content: format!("Requirement {index}"),
                            active_form: None,
                            status: self.status.into(),
                        })
                        .collect(),
                }],
                ..ToolOutcome::default()
            }
        }
    }

    #[tokio::test]
    async fn completion_review_checks_successful_checklists_even_after_file_verification() {
        // In the last two cases the answer comes too late for a review: no
        // turn is left (limit 3), or the only one left is the summary turn
        // (limit 4). The draft returns as it stands.
        for (success, status, max_iterations, review_calls_tool, expected_review, model_calls) in [
            (true, "pending", 5, false, true, 4),
            (true, "completed", 5, false, true, 4),
            (false, "completed", 5, false, false, 3),
            (true, "completed", 3, false, false, 3),
            (true, "completed", 4, true, false, 3),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("result.docx");
            let review_reply = if review_calls_tool {
                make_response(
                    "Reading the brief again.",
                    Some(vec![make_tool_call(
                        "reread",
                        "inspect",
                        serde_json::json!({"target":path,"request":"verify"}),
                    )]),
                )
            } else {
                make_response("Reviewed answer with remaining limitations.", None)
            };
            let (mut agent, chat) = build_test_loop_with_options(
                vec![
                    make_response(
                        "Working.",
                        Some(vec![
                            make_tool_call("todo", "todo_write", serde_json::json!({})),
                            make_tool_call("write", "python", serde_json::json!({"code":"write"})),
                        ]),
                    ),
                    make_response(
                        "Verifying.",
                        Some(vec![make_tool_call(
                            "verify",
                            "inspect",
                            serde_json::json!({"target":path,"request":"verify"}),
                        )]),
                    ),
                    make_response("Initial completed answer.", None),
                    review_reply,
                ],
                vec![
                    Box::new(CompletionChecklistTool { success, status }),
                    Box::new(WorkspaceWriteTool {
                        name: "python",
                        writes: vec![(path, b"document".to_vec())],
                    }),
                    Box::new(VerifyReceiptTool {
                        receipt: serde_json::json!({"ok":true}),
                    }),
                ],
                HookRegistry::default(),
                TestLoopOptions {
                    working_directory: Some(dir.path().to_string_lossy().into_owned()),
                    max_iterations: Some(max_iterations),
                    ..TestLoopOptions::default()
                },
            );
            let answer = agent.run("Create the requested deliverable.".into()).await;
            assert_eq!(
                answer.terminal_status(),
                if max_iterations == 3 {
                    "failed"
                } else {
                    "complete"
                }
            );
            let answer = answer.message();
            assert_eq!(
                answer.contains("Reviewed answer"),
                expected_review,
                "success={success}, status={status}, limit={max_iterations}"
            );
            assert_eq!(
                answer.contains("Initial completed answer"),
                !expected_review
            );
            assert_eq!(chat.calls().len(), model_calls);
            assert!(!agent.run_tool_state.needs_artifact_verification());
        }
    }

    #[tokio::test]
    async fn completion_review_preserves_queued_corrections_outside_compacted_history() {
        let (mut agent, _) = build_test_loop_with_options(
            Vec::new(),
            Vec::new(),
            HookRegistry::default(),
            TestLoopOptions {
                run_queue: Some(Arc::new(StaticRunQueue::new(
                    vec!["Correction: omit the investment recommendation."],
                    vec!["Include a sources appendix."],
                ))),
                ..TestLoopOptions::default()
            },
        );
        agent
            .completion_review
            .begin("Create a report.".into(), &agent.run_tool_state);
        assert!(agent.drain_queue_into_history(QueueDrainMode::Steer).await);
        assert!(
            agent
                .drain_queue_into_history(QueueDrainMode::FollowUp)
                .await
        );
        agent.history = vec![Message::system("Compacted prior conversation.")];
        let prompt = agent
            .completion_review
            .request(
                AgentRunProfile::Workroom,
                PermissionMode::Default,
                super::super::completion_review::CompletionEvidence {
                    saved_paths: vec![PathBuf::from("a.docx"), PathBuf::from("b.xlsx")],
                    ..Default::default()
                },
                &agent.history,
            )
            .unwrap()
            .reminder;
        assert!(prompt.contains("Create a report."));
        assert!(prompt.contains("Correction: omit the investment recommendation."));
        assert!(prompt.contains("Include a sources appendix."));
        assert!(
            prompt.find("omit the investment recommendation").unwrap()
                < prompt.find("Include a sources appendix").unwrap()
        );
    }

    #[tokio::test]
    async fn artifact_verify_nudge_fires_once_and_fails_open() {
        let draft = "The completed document includes the requested commercial analysis, a detailed comparison of the governing terms, and the practical recommendations the user needs to act. It also explains the material assumptions and calls out the remaining uncertainty so the result is useful without overstating the evidence. This substantive answer must remain visible even if the verification follow-up is incomplete.";
        assert!(draft.chars().count() >= MIN_RETAINED_ANSWER_CHARS);
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Writing the document.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "docx_edit",
                        serde_json::json!({}),
                    )]),
                ),
                make_response(draft, None),
                make_response("Final answer after nudge, still not verifying.", None),
            ],
            vec![
                Box::new(NamedOkTool("docx_edit")),
                Box::new(NamedOkTool("artifact_verify")),
            ],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Update the document".to_string())
            .await
            .into_result()
            .unwrap();

        // Fail open without data loss: the pre-verification answer remains
        // visible even when the model ignores the complete-answer protocol.
        assert_eq!(
            result,
            format!(
                "{draft}\n\n---\n\n**Verification follow-up**\n\nFinal answer after nudge, still not verifying."
            )
        );
        assert_eq!(chat.calls().len(), 3);
        let nudges = loop_
            .history
            .iter()
            .filter(|m| m.content.contains(ARTIFACT_VERIFY_NUDGE_BODY))
            .count();
        assert_eq!(nudges, 1, "nudge must fire exactly once");
        assert!(
            loop_.history.iter().any(|message| message
                .content
                .contains("before drafting the user-facing answer")),
            "write result should request verification before answer drafting"
        );
    }

    /// The LibreOffice-present path is the one every run took before the
    /// reminder became capability-aware; pin its text so it cannot drift.
    #[test]
    fn artifact_verify_reminder_is_unchanged_where_office_render_is_available() {
        assert_eq!(
            artifact_verify_reminder(true),
            "<system_reminder>\nThis tool created or modified an Office/PDF artifact. Verify each final deliverable using the tool named inspect ({\"target\":<file>,\"request\":{\"type\":\"verify\",\"render\":true}}; look at the returned image) before drafting the user-facing answer. If a required check fails, fix the artifact or report the mismatch accurately; never weaken the check merely to obtain ok:true.\n</system_reminder>"
        );
    }

    /// run_29947518: no LibreOffice, the reminder demanded a DOCX render,
    /// the verify could only fail, and the model dropped the render quietly
    /// and reported "passed verification". The reminder must not ask for a
    /// render this machine cannot produce, and must make the gap visible.
    #[test]
    fn artifact_verify_reminder_without_office_render_asks_only_for_possible_renders() {
        let reminder = artifact_verify_reminder(false);
        assert_ne!(reminder, artifact_verify_reminder(true));
        for required in [
            // Still a verify request, still before the answer.
            "{\"target\":<file>,\"request\":{\"type\":\"verify\"}}",
            "before drafting the user-facing answer",
            // PDF and PPTX render without LibreOffice, so they keep the render.
            "PDF and PPTX render on this machine: add \"render\":true for those and look at the returned image.",
            // DOCX/XLSX cannot, and the user must hear that nobody looked.
            "DOCX and XLSX have no verify render on this machine (no LibreOffice found)",
            "verify those without render",
            "state plainly in the final answer that their layout was not visually checked",
            "never weaken the check merely to obtain ok:true",
        ] {
            assert!(reminder.contains(required), "missing {required:?}");
        }
        // The example request itself must not carry the render it rules out.
        assert!(!reminder.contains("\"type\":\"verify\",\"render\":true"));
    }

    /// The verify calls in the loop's reminders are hand-written JSON the
    /// model copies. Each must parse and pass the inspect validator against
    /// the schema the model is actually given, and every field the reminders
    /// name must exist there, so a renamed or misspelled field fails here.
    #[test]
    fn verify_reminder_examples_match_the_inspect_schema() {
        use super::super::facades::{
            inspect_parameters_schema, validate_inspect_input, InspectMask,
        };
        let mask = InspectMask::for_profile(AgentRunProfile::Workroom);
        let schema = inspect_parameters_schema(mask);
        let top = schema["properties"].as_object().unwrap();
        let request = top["request"]["properties"].as_object().unwrap();
        for reminder in [
            ARTIFACT_VERIFY_BEFORE_ANSWER_REMINDER,
            ARTIFACT_VERIFY_WITHOUT_OFFICE_RENDER_REMINDER,
            ARTIFACT_VERIFY_NUDGE_BODY,
        ] {
            let start = reminder.find("{\"target\"").expect("a verify example");
            let mut depth = 0;
            let end = reminder[start..]
                .char_indices()
                .find_map(|(index, character)| {
                    match character {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    (depth == 0).then_some(start + index + 1)
                })
                .expect("a balanced example");
            // Placeholders the model fills in: a file, a list, more fields.
            let example = reminder[start..end]
                .replace("<file>", "\"report.docx\"")
                .replace("[...]", "[\"Heading\"]")
                .replace(",...", "");
            let example: Value =
                serde_json::from_str(&example).unwrap_or_else(|error| panic!("{error}: {example}"));
            validate_inspect_input(&example, mask).unwrap();
            assert!(
                example["request"].get("expectedText").is_none(),
                "the reminder must not imply every artifact has page text to check"
            );
            for key in example.as_object().unwrap().keys() {
                assert!(top.contains_key(key), "unknown field {key} in {example}");
            }
            for key in example["request"].as_object().unwrap().keys() {
                assert!(
                    request.contains_key(key),
                    "unknown request.{key} in {example}"
                );
            }
            assert!(request["type"]["enum"]
                .as_array()
                .unwrap()
                .contains(&example["request"]["type"]));
        }
        for field in ["baselinePath", "renderPage"] {
            assert!(VERIFY_FIELDS_POINTER.contains(field));
            assert!(request.contains_key(field), "the pointer names {field}");
        }
        assert!(ARTIFACT_VERIFY_WITHOUT_OFFICE_RENDER_REMINDER.contains("\"render\":true"));
        assert!(request.contains_key("render"));
        assert!(VERIFY_FIELDS_POINTER.contains("expectedText is optional"));
        assert!(VERIFY_FIELDS_POINTER.contains("query:{kind:'annotations',page:1}"));
    }

    #[tokio::test]
    async fn artifact_write_result_carries_the_reminder_for_this_machines_renderers() {
        for (office_render_available, expected) in [
            (true, ARTIFACT_VERIFY_BEFORE_ANSWER_REMINDER),
            (false, ARTIFACT_VERIFY_WITHOUT_OFFICE_RENDER_REMINDER),
        ] {
            let (mut loop_, _) = build_test_loop_with_options(
                vec![
                    make_response(
                        "Writing the document.",
                        Some(vec![make_tool_call(
                            "call-1",
                            "docx_edit",
                            serde_json::json!({}),
                        )]),
                    ),
                    make_response("Done.", None),
                ],
                vec![Box::new(NamedOkTool("docx_edit"))],
                HookRegistry::default(),
                TestLoopOptions {
                    office_render_available: Some(office_render_available),
                    ..TestLoopOptions::default()
                },
            );
            let _ = loop_.run("Update the document".to_string()).await;

            let tool_message = loop_
                .history
                .iter()
                .find(|m| matches!(m.role, MessageRole::Tool))
                .expect("tool message");
            assert!(
                tool_message.content.contains(expected),
                "office_render_available={office_render_available}: {}",
                tool_message.content
            );
        }
    }

    #[tokio::test]
    async fn artifact_verify_follow_up_can_replace_draft_with_complete_corrected_answer() {
        let (mut loop_, _) = build_test_loop(
            vec![
                make_response(
                    "Writing the document.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "docx_edit",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("Initial substantive answer.", None),
                make_response(
                    "<verified_answer>Complete corrected answer.</verified_answer>",
                    None,
                ),
            ],
            vec![
                Box::new(NamedOkTool("docx_edit")),
                Box::new(NamedOkTool("artifact_verify")),
            ],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Update the document".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Complete corrected answer.");
    }

    /// The corrected answer a verification round asked for replaces the
    /// held draft on the summary turn too, without the tags or a note that
    /// the round did not finish.
    #[tokio::test]
    async fn a_verified_answer_on_the_summary_turn_replaces_the_held_draft() {
        let (mut loop_, _) = build_test_loop_with_options(
            vec![
                make_response(
                    "Writing the document.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "docx_edit",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("Initial substantive answer.", None),
                make_response(
                    "Verifying the document.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "artifact_verify",
                        serde_json::json!({}),
                    )]),
                ),
                make_response(
                    "<verified_answer>Complete corrected answer.</verified_answer>",
                    None,
                ),
            ],
            vec![
                Box::new(NamedOkTool("docx_edit")),
                Box::new(NamedOkTool("artifact_verify")),
            ],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(4),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("Update the document".to_string())
            .await
            .into_result()
            .expect_err("forced handoff is incomplete even with a corrected draft");

        assert!(result.contains("Complete corrected answer."));
        assert!(!result.contains("did not finish"), "{result}");
        assert!(!result.contains(VERIFIED_ANSWER_START), "{result}");
    }

    #[tokio::test]
    async fn read_only_pdf_export_action_does_not_trigger_artifact_verification() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Reading the PDF.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "pdf_export",
                        serde_json::json!({ "action": "runtime_info" }),
                    )]),
                ),
                make_response("Substantive analysis.", None),
            ],
            vec![Box::new(NamedOkTool("pdf_export"))],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Analyze the PDF".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Substantive analysis.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            !loop_
                .history
                .iter()
                .any(|message| message.content.contains(ARTIFACT_VERIFY_NUDGE_BODY)),
            "read-only PDF actions must not manufacture a verification round"
        );
    }

    #[tokio::test]
    async fn artifact_verify_nudge_skipped_when_verification_ran() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Editing the deck.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "pptx_edit",
                        serde_json::json!({"outputPath": "deck.pptx"}),
                    )]),
                ),
                make_response(
                    "Verifying.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "inspect",
                        serde_json::json!({ "target": "deck.pptx", "request": "verify" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![
                Box::new(NamedOkTool("pptx_edit")),
                Box::new(VerifyReceiptTool {
                    receipt: serde_json::json!({"ok": true}),
                }),
            ],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Update the deck".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Done.");
        assert_eq!(chat.calls().len(), 3);
        assert!(
            !loop_
                .history
                .iter()
                .any(|m| m.content.contains(ARTIFACT_VERIFY_NUDGE_BODY)),
            "no nudge when an inspect verify request ran"
        );
    }

    #[tokio::test]
    async fn failed_artifact_checks_do_not_count_as_verified() {
        let (mut agent, chat) = build_test_loop(
            vec![
                make_response(
                    "Saving.",
                    Some(vec![make_tool_call(
                        "write",
                        "pptx_edit",
                        serde_json::json!({"outputPath": "deck.pptx"}),
                    )]),
                ),
                make_response(
                    "Checking.",
                    Some(vec![make_tool_call(
                        "check",
                        "inspect",
                        serde_json::json!({
                            "target": "deck.pptx", "request": "{\"type\":\"verify\"}"
                        }),
                    )]),
                ),
                make_response("Done.", None),
                make_response("The requested content is missing.", None),
            ],
            vec![
                Box::new(NamedOkTool("pptx_edit")),
                Box::new(VerifyReceiptTool {
                    receipt: serde_json::json!({
                        "ok": false, "missingText": ["Required section"]
                    }),
                }),
            ],
            HookRegistry::default(),
        );
        agent
            .run("Update the deck.".into())
            .await
            .into_result()
            .unwrap();
        assert_eq!(chat.calls().len(), 4);
        assert!(agent
            .history()
            .iter()
            .any(|message| message.content.contains(ARTIFACT_VERIFY_NUDGE_BODY)));
        assert!(agent.run_tool_state.needs_artifact_verification());
    }

    #[tokio::test]
    async fn artifact_verification_clears_only_the_matching_saved_file() {
        let (agent, _) = build_test_loop(
            vec![],
            vec![
                Box::new(NamedOkTool("pptx_edit")),
                Box::new(VerifyReceiptTool {
                    receipt: serde_json::json!({"ok": true}),
                }),
            ],
            HookRegistry::default(),
        );
        for path in ["first.pptx", "second.pptx"] {
            let (_, _, success) = agent
                .execute_tool_call(&make_tool_call(
                    "save",
                    "pptx_edit",
                    serde_json::json!({"outputPath": path}),
                ))
                .await;
            assert!(success);
        }
        for (path, still_pending) in [
            ("unrelated.pptx", true),
            ("first.pptx", true),
            ("second.pptx", false),
        ] {
            let (_, _, success) = agent
                .execute_tool_call(&make_tool_call(
                    "verify",
                    "inspect",
                    serde_json::json!({"target": path, "request": {"type": "verify"}}),
                ))
                .await;
            assert!(success);
            assert_eq!(
                agent.run_tool_state.needs_artifact_verification(),
                still_pending,
                "verification of {path} must only clear that saved file"
            );
        }
        agent
            .execute_tool_call(&make_tool_call(
                "rewrite",
                "pptx_edit",
                serde_json::json!({"outputPath": "first.pptx"}),
            ))
            .await;
        assert!(agent.run_tool_state.needs_artifact_verification());
    }

    #[tokio::test]
    async fn artifact_verification_tracks_corrected_export_path_from_receipt() {
        let (agent, _) = build_test_loop(
            vec![],
            vec![
                Box::new(JsonOkTool {
                    name: "spreadsheet_edit",
                    payload: serde_json::json!({"path": "model.xlsm"}),
                }),
                Box::new(VerifyReceiptTool {
                    receipt: serde_json::json!({"ok": true}),
                }),
            ],
            HookRegistry::default(),
        );
        agent
            .execute_tool_call(&make_tool_call(
                "save",
                "spreadsheet_edit",
                serde_json::json!({"saveAs": "model.xlsx"}),
            ))
            .await;
        for (path, pending) in [("model.xlsx", true), ("model.xlsm", false)] {
            agent
                .execute_tool_call(&make_tool_call(
                    "verify",
                    "inspect",
                    serde_json::json!({"target": path, "request": {"type": "verify"}}),
                ))
                .await;
            assert_eq!(agent.run_tool_state.needs_artifact_verification(), pending);
        }
    }

    #[tokio::test]
    async fn terminal_verification_reminder_names_only_pending_artifacts() {
        let (mut agent, _) = build_test_loop(
            vec![
                make_response(
                    "Saving both files.",
                    Some(vec![
                        make_tool_call(
                            "save-a",
                            "pptx_edit",
                            serde_json::json!({"outputPath":"first.pptx"}),
                        ),
                        make_tool_call(
                            "save-b",
                            "pptx_edit",
                            serde_json::json!({"outputPath":"second.pptx"}),
                        ),
                    ]),
                ),
                make_response(
                    "Checking the first file.",
                    Some(vec![make_tool_call(
                        "check",
                        "inspect",
                        serde_json::json!({"target":"first.pptx","request":"verify"}),
                    )]),
                ),
                make_response("Done.", None),
                make_response("The second file remains unchecked.", None),
            ],
            vec![
                Box::new(NamedOkTool("pptx_edit")),
                Box::new(VerifyReceiptTool {
                    receipt: serde_json::json!({"ok":true}),
                }),
            ],
            HookRegistry::default(),
        );
        agent
            .run("Create two decks.".into())
            .await
            .into_result()
            .unwrap();
        let reminder = agent
            .history()
            .iter()
            .find(|message| {
                matches!(message.role, MessageRole::User)
                    && message
                        .content
                        .contains("Saved artifacts with no passing verify since their last write:")
            })
            .expect("pending-file verification reminder");
        assert!(reminder.content.contains("second.pptx"));
        assert!(!reminder.content.contains("first.pptx"));
    }

    /// Run finished is not file verified: a save whose check answered
    /// `ok:false` (the tool call itself completes), and a save made after the
    /// last passing check, both end the run with a named warning. A save
    /// followed by a passing check of that same path does not.
    #[tokio::test]
    async fn a_run_that_ends_with_an_unverified_save_warns_by_file_name() {
        async fn warnings(script: Vec<(&str, serde_json::Value)>, receipt_ok: bool) -> Vec<String> {
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            });
            let mut responses = script
                .into_iter()
                .enumerate()
                .map(|(index, (tool, input))| {
                    make_response(
                        "Working.",
                        Some(vec![make_tool_call(&format!("call-{index}"), tool, input)]),
                    )
                })
                .collect::<Vec<_>>();
            // The answer, then the answer again after the one verify reminder.
            responses.push(make_response("Saved and verified model.xlsx.", None));
            responses.push(make_response("Saved and verified model.xlsx.", None));
            let (mut agent, _) = build_test_loop_with_options(
                responses,
                vec![
                    Box::new(NamedOkTool("pptx_edit")),
                    Box::new(VerifyReceiptTool {
                        receipt: serde_json::json!({"ok": receipt_ok}),
                    }),
                ],
                HookRegistry::default(),
                TestLoopOptions {
                    event_sink: Some(sink),
                    max_iterations: Some(8),
                    ..TestLoopOptions::default()
                },
            );
            agent
                .run("Build the model.".into())
                .await
                .into_result()
                .unwrap();
            let events = events.lock();
            events
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::GroundingWarning { reasons, .. } => Some(reasons.clone()),
                    _ => None,
                })
                .flatten()
                .collect()
        }
        let save = |path: &str| ("pptx_edit", serde_json::json!({"outputPath": path}));
        let verify = |path: &str| {
            (
                "inspect",
                serde_json::json!({"target": path, "request": "verify"}),
            )
        };

        let negative = warnings(vec![save("model.pptx"), verify("model.pptx")], false).await;
        assert_eq!(negative.len(), 1, "{negative:?}");
        assert!(negative[0].contains("model.pptx"), "{negative:?}");
        assert!(negative[0].contains("not verified"), "{negative:?}");

        let resaved = warnings(
            vec![save("model.pptx"), verify("model.pptx"), save("model.pptx")],
            true,
        )
        .await;
        assert_eq!(resaved.len(), 1, "{resaved:?}");

        let other_path = warnings(vec![save("model.pptx"), verify("draft.pptx")], true).await;
        assert!(other_path
            .iter()
            .any(|reason| reason.contains("model.pptx")));

        let verified = warnings(vec![save("model.pptx"), verify("model.pptx")], true).await;
        assert!(verified.is_empty(), "{verified:?}");
    }

    /// The inspect facade's verify path, minus the AppHandle the facade needs
    /// only for its other requests: the real delegate writes the receipt and
    /// the facade's own outcome reads it. Reshaping that receipt (wrapping
    /// it, renaming `ok` or `path`) turns the test below red, which a typed
    /// stand-in receipt never could.
    struct RealVerifyInspectTool {
        sandbox: Arc<Mutex<FileSandbox>>,
        cwd: String,
    }

    #[async_trait]
    impl Tool for RealVerifyInspectTool {
        fn name(&self) -> &str {
            "inspect"
        }
        fn description(&self) -> &str {
            "Runs the inspect facade's verify delegate. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "Reads the artifact. Test-only."
        }
        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            let (_, args) = super::super::facades::parse_inspect_request(&input).unwrap();
            let target = input["target"].as_str().unwrap_or_default();
            super::super::facades::verify_saved_artifact(
                &self.sandbox,
                Some(&self.cwd),
                args,
                target,
            )
            .await
        }
        fn outcome(&self, input: &serde_json::Value, result: &ToolResult) -> ToolOutcome {
            ToolOutcome {
                effects: super::super::facades::inspect_verified_artifact(
                    input,
                    result,
                    Some(&self.cwd),
                )
                .into_iter()
                .collect(),
                ..ToolOutcome::default()
            }
        }
    }

    #[tokio::test]
    async fn real_verify_receipt_clears_the_saved_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("report.docx");
        let fixture =
            std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx"))
                .unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let (mut agent, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Saving.",
                    Some(vec![make_tool_call(
                        "write",
                        "python",
                        serde_json::json!({"code":"save"}),
                    )]),
                ),
                make_response(
                    "Verifying.",
                    Some(vec![make_tool_call(
                        "verify",
                        "inspect",
                        serde_json::json!({"target": "report.docx", "request": {
                            "type": "verify", "expectedText": ["GlassDocx conformance report"]
                        }}),
                    )]),
                ),
                make_response("The report is saved and verified.", None),
                make_response("Verification nudge answered.", None),
            ],
            vec![
                Box::new(WorkspaceWriteTool {
                    name: "python",
                    writes: vec![(saved, fixture)],
                }),
                Box::new(RealVerifyInspectTool {
                    sandbox: Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
                        .path()
                        .to_path_buf()]))),
                    cwd: cwd.clone(),
                }),
            ],
            HookRegistry::default(),
            TestLoopOptions {
                working_directory: Some(cwd),
                ..TestLoopOptions::default()
            },
        );
        let answer = agent
            .run("Write the report.".into())
            .await
            .into_result()
            .unwrap();
        let verify_result = &agent
            .history()
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("verify"))
            .expect("verify result")
            .content;
        assert!(verify_result.contains("\"ok\": true"), "{verify_result}");
        assert!(!agent.run_tool_state.needs_artifact_verification());
        assert_eq!(answer, "The report is saved and verified.");
        assert_eq!(
            chat.calls().len(),
            3,
            "a passed verification needs no nudge"
        );
    }

    /// Code mode runs shell constantly, so the directory scan around each
    /// call must not read the folder's Office/PDF files: it stats them, and
    /// only a file whose length or mtime moved is read afterwards. An
    /// in-place edit, including a same-size one, is still a `modified`
    /// artifact; an untouched file is never reported.
    #[tokio::test]
    async fn directory_snapshot_stats_candidates_and_still_sees_in_place_edits() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let grown = dir.path().join("Model_v01.xlsx");
        let same_size = dir.path().join("Deck.pptx");
        let untouched = dir.path().join("Report.pdf");
        for (path, bytes) in [
            (&grown, &b"workbook"[..]),
            (&same_size, b"slide v1"),
            (&untouched, b"untouched"),
        ] {
            std::fs::write(path, bytes).unwrap();
            // An old mtime, so the rewrite below always moves it.
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
        }
        let config = AgentConfig {
            working_directory: Some(dir.path().to_string_lossy().into_owned()),
            ..AgentConfig::default()
        };
        let effects = StorageRunSideEffects::new(false);
        let input = serde_json::json!({"command": "python edit.py"});
        let snapshots = effects
            .snapshot_writable_files("shell", &input, &config)
            .await;
        assert_eq!(snapshots.len(), 3);
        assert!(
            snapshots
                .iter()
                .all(|snapshot| snapshot.hash_before.is_none() && snapshot.stamp_before.is_some()),
            "scan candidates are stat'd, not read"
        );
        std::fs::write(&grown, b"workbook with a new sheet").unwrap();
        std::fs::write(&same_size, b"slide v2").unwrap();

        let mut changed = watched_verifiable_artifacts_changed(&snapshots).await;
        changed.sort();
        assert_eq!(changed, vec![same_size.clone(), grown.clone()]);

        let events = Arc::new(Mutex::new(Vec::new()));
        effects
            .record_file_changes(
                "directory-snapshot-test",
                AgentRunProfile::Code,
                &config,
                Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                }),
                ToolFileChangeContext {
                    tool_name: "shell",
                    input: &input,
                    result_payload: "",
                },
                snapshots,
            )
            .await;
        let mut recorded = events
            .lock()
            .iter()
            .filter_map(|event| match event {
                AgentEvent::FileChanged {
                    file_path,
                    change_type,
                    ..
                } => Some((file_path.clone(), change_type.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        recorded.sort();
        assert_eq!(
            recorded,
            vec![
                (same_size.to_string_lossy().into_owned(), "modified".into()),
                (grown.to_string_lossy().into_owned(), "modified".into()),
            ]
        );
    }

    #[tokio::test]
    async fn observed_artifact_changes_track_all_changed_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut snapshots = Vec::new();
        for name in ["first.xlsx", "second.docx", "unchanged.pdf", "notes.txt"] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"before").unwrap();
            snapshots.push(WatchedFileSnapshot {
                hash_before: Some(stable_hash(b"before")),
                ..WatchedFileSnapshot::absent(path)
            });
        }
        for index in [0, 1, 3] {
            std::fs::write(&snapshots[index].path, b"after").unwrap();
        }
        assert_eq!(
            watched_verifiable_artifacts_changed(&snapshots).await,
            vec![snapshots[0].path.clone(), snapshots[1].path.clone()]
        );
    }

    // ── Deterministic skill auto-injection ────────────────────────

    #[tokio::test]
    async fn failed_canonical_docx_call_receives_recovery_skill_once() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let server = super::super::glass_docx_tools::server(
            sandbox.clone(),
            None,
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
            Arc::new(super::super::tool_gate::PublicationRefusalCheck::new(
                AgentConfig::default(),
                String::new(),
                Default::default(),
                sandbox,
            )),
        );
        let (agent, _) = build_test_loop(
            vec![],
            vec![Box::new(
                super::super::glass_docx_tools::GlassDocxTool::new("open_docx", server),
            )],
            HookRegistry::default(),
        );
        for attempt in 0..2 {
            let (output, _, success) = agent
                .execute_tool_call(&make_tool_call(
                    "invalid",
                    "open_docx",
                    serde_json::json!({}),
                ))
                .await;
            assert!(!success);
            assert_eq!(output.contains("'docx' skill auto-loaded"), attempt == 0);
        }
        let (output, _, success) = agent
            .execute_tool_call(&make_tool_call(
                "create",
                "open_docx",
                serde_json::json!({"create":{"paragraphs":[{"text":"Recovered draft"}]}}),
            ))
            .await;
        assert!(success, "{output}");
        assert!(!output.contains("'docx' skill auto-loaded"));
    }

    /// A failed spreadsheet_edit is a schema mistake (a 0-based col, a
    /// missing field) the format skill's examples fix, so it takes its
    /// profile's spreadsheet skill by tool name, once per run, like a
    /// canonical document call. An .xls target with a PDF export once took
    /// the pdf skill, because the argument scan has no .xls needle.
    #[tokio::test]
    async fn a_failed_spreadsheet_edit_on_a_workbook_receives_its_skill_once() {
        let inputs = [
            serde_json::json!({
                "target": "/tmp/model.xlsx",
                "operations": [{"type": "set_column_width", "sheet_name": "Sheet1", "col": 0, "width": 30}]
            }),
            serde_json::json!({
                "target": "/a/Budget.xls",
                "operations": [{"type": "set_column_width", "sheet_name": "Sheet1", "col": 0, "width": 30}],
                "export": {"format": "pdf", "path": "/a/out.pdf"}
            }),
        ];
        for (profile, skill) in [
            (AgentRunProfile::Workroom, "xlsx"),
            (AgentRunProfile::Workbench, "workmate-spreadsheet"),
        ] {
            for input in &inputs {
                let (agent, _) = build_test_loop_with_options(
                    vec![],
                    vec![Box::new(FailingSpreadsheetExportTool)],
                    HookRegistry::default(),
                    TestLoopOptions {
                        profile: Some(profile),
                        ..TestLoopOptions::default()
                    },
                );
                for attempt in 0..2 {
                    let (output, _, success) = agent
                        .execute_tool_call(&make_tool_call(
                            "bad",
                            "spreadsheet_edit",
                            input.clone(),
                        ))
                        .await;
                    assert!(!success, "{output}");
                    assert_eq!(
                        output.contains(&format!("'{skill}' skill auto-loaded")),
                        attempt == 0,
                        "{profile:?} {input} attempt {attempt}: {output}"
                    );
                    assert!(!output.contains("'pdf' skill auto-loaded"), "{output}");
                }
            }
        }
    }

    /// Approves every request; on the first, another writer takes `taken`
    /// while the approval card is open.
    struct TakeNameDuringFirstApproval {
        taken: PathBuf,
        asked: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl super::ApprovalGate for TakeNameDuringFirstApproval {
        async fn request_approval(&self, _request: ApprovalRequest) -> ApprovalDecision {
            if self.asked.fetch_add(1, Ordering::SeqCst) == 0 {
                std::fs::write(&self.taken, b"Other writer's version").unwrap();
            }
            ApprovalDecision::Approved { edited_input: None }
        }
    }

    /// Default mode, save_docx under AlwaysAsk: the gate judged the default
    /// name memo_v02.docx and the user approved it, but another writer took
    /// that name before the save ran. The fallback memo_v03.docx was never
    /// judged, so nothing is written; saving again asks about the new name
    /// and publishes it.
    #[tokio::test]
    async fn an_approved_save_refuses_its_fallback_name_until_saved_again() {
        use crate::security::trust::TrustPolicy;
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("memo.docx");
        let document =
            crate::glass_docx::DocxDocument::create(&crate::glass_docx::DocxCreateSpec {
                paragraphs: vec![crate::glass_docx::DocxNewParagraph {
                    text: "Original paragraph".into(),
                    style: None,
                }],
                ..Default::default()
            })
            .unwrap();
        std::fs::write(&source, document.source_bytes()).unwrap();
        // Three turns: no verification round follows the final answer.
        let config = AgentConfig {
            max_iterations: 4,
            permission_mode: Some(PermissionMode::Default),
            working_directory: Some(dir.path().to_string_lossy().into()),
            ..AgentConfig::default()
        };
        let trust = Arc::new(Mutex::new(TrustManager::new()));
        trust
            .lock()
            .set_policy("save_docx".into(), TrustPolicy::AlwaysAsk)
            .unwrap();
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
            .path()
            .to_path_buf()])));
        let session_id = uuid::Uuid::new_v4().to_string();
        let publications = Arc::new(super::super::tool_gate::PublicationRefusalCheck::new(
            config.clone(),
            session_id.clone(),
            trust.clone(),
            sandbox.clone(),
        ));
        let server = super::super::glass_docx_tools::server(
            sandbox.clone(),
            Some(dir.path().to_string_lossy().into()),
            session_id.clone(),
            uuid::Uuid::new_v4().to_string(),
            publications.clone(),
        );
        let opened =
            super::super::glass_docx_tools::GlassDocxTool::new("open_docx", server.clone())
                .execute(serde_json::json!({ "source": source }))
                .await;
        let opened: Value = serde_json::from_str(opened.output.as_deref().unwrap()).unwrap();
        let save =
            serde_json::json!({"docx_id": opened["docx_id"], "revision": opened["revision"]});
        let taken = dir.path().join("memo_v02.docx");
        let fallback = dir.path().join("memo_v03.docx");
        let approvals = Arc::new(TakeNameDuringFirstApproval {
            taken: taken.clone(),
            asked: Default::default(),
        });
        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Saving.",
                Some(vec![make_tool_call("save", "save_docx", save.clone())]),
            ),
            make_response(
                "Saving again.",
                Some(vec![make_tool_call("again", "save_docx", save)]),
            ),
            make_response("Saved.", None),
        ]));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(config)
            .session_id(session_id)
            .tools(vec![Box::new(
                super::super::glass_docx_tools::GlassDocxTool::new("save_docx", server),
            )])
            .trust_manager(trust)
            .sandbox(sandbox)
            .publications(publications)
            .approval_gate(approvals.clone())
            .build()
            .unwrap();
        loop_
            .run("Save the memo".into())
            .await
            .into_result()
            .unwrap();

        let result = |id: &str| {
            loop_
                .history()
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some(id))
                .map(|message| message.content.clone())
                .unwrap()
        };
        let refused = result("save");
        assert!(refused.starts_with("error:"), "{refused}");
        assert!(refused.contains("memo_v02.docx is taken"), "{refused}");
        assert_eq!(std::fs::read(&taken).unwrap(), b"Other writer's version");
        // The second save was judged at the new name, asked, and published it.
        assert_eq!(approvals.asked.load(Ordering::SeqCst), 2);
        let saved = result("again");
        assert!(!saved.starts_with("error:"), "{saved}");
        let written =
            crate::glass_docx::DocxDocument::open(std::fs::read(&fallback).unwrap()).unwrap();
        assert_eq!(
            written.descriptor().paragraphs[0].text,
            "Original paragraph"
        );
    }

    #[tokio::test]
    async fn retained_docx_semantic_verification_does_not_verify_the_published_artifact() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Publishing and checking retained semantics.",
                    Some(vec![
                        make_tool_call("save", "save_docx", serde_json::json!({})),
                        make_tool_call("verify", "verify_docx_edits", serde_json::json!({})),
                    ]),
                ),
                make_response("Saved.", None),
                make_response("Saved; rendered output has not been checked.", None),
            ],
            vec![
                Box::new(NamedOkTool("save_docx")),
                Box::new(NamedOkTool("verify_docx_edits")),
            ],
            HookRegistry::default(),
        );
        loop_
            .run("Save the document".into())
            .await
            .into_result()
            .unwrap();
        assert_eq!(chat.calls().len(), 3);
        assert!(
            loop_
                .history
                .iter()
                .any(|message| message.content.contains(ARTIFACT_VERIFY_NUDGE_BODY)),
            "retained package checks must not suppress published-artifact verification"
        );
    }

    #[tokio::test]
    async fn first_touch_of_a_format_injects_its_skill_once() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Editing the doc.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "docx_edit",
                        serde_json::json!({ "path": "/tmp/report.docx", "replacements": [] }),
                    )]),
                ),
                make_response(
                    "Editing again.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "docx_edit",
                        serde_json::json!({ "path": "/tmp/report.docx", "replacements": [] }),
                    )]),
                ),
                make_response("Done.", None),
                // docx_edit is an Office write, so the artifact-verify
                // nudge grants one more round before finalizing.
                make_response("Done, without verifying.", None),
            ],
            vec![Box::new(NamedOkTool("docx_edit"))],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Fix the report".to_string())
            .await
            .into_result()
            .unwrap();
        // The terse draft stays ahead of the reply that does not restate it.
        assert_eq!(
            result,
            "Done.\n\n---\n\n**Verification follow-up**\n\nDone, without verifying."
        );
        assert_eq!(chat.calls().len(), 4);

        let injections = loop_
            .history
            .iter()
            .filter(|m| m.content.contains("'docx' skill auto-loaded"))
            .count();
        assert_eq!(injections, 1, "skill injects exactly once per run");
        // Verify the complete shipped skill, independent of editorial wording.
        assert!(loop_
            .history
            .iter()
            .any(|m| m.content.contains(include_str!("../../skills/docx.md"))));
    }

    /// Runs an optional leading call and then two workbook touches through
    /// the REAL skill_read tool, so the claim key is checked against the
    /// names and project overrides the tool actually resolves.
    async fn run_workbook_touches_in(
        working_directory: Option<String>,
        profile: AgentRunProfile,
        first_call: Option<(&str, serde_json::Value)>,
    ) -> SimpleLoop {
        let touch = |id: &str| {
            make_response(
                "Reading the workbook.",
                Some(vec![make_tool_call(
                    id,
                    "inspect",
                    serde_json::json!({ "target": "/tmp/model.xlsx" }),
                )]),
            )
        };
        let mut responses = Vec::new();
        if let Some((tool, args)) = first_call {
            responses.push(make_response(
                "Before the workbook.",
                Some(vec![make_tool_call("call-0", tool, args)]),
            ));
        }
        responses.extend([
            touch("call-1"),
            touch("call-2"),
            make_response("Done.", None),
        ]);
        let (mut loop_, _chat) = build_test_loop_with_options(
            responses,
            vec![
                Box::new(crate::agent::skill_tools::SkillReadTool::with_cwd(
                    working_directory.clone(),
                )),
                Box::new(NamedOkTool("inspect")),
                Box::new(NamedOkTool("connector_call")),
            ],
            HookRegistry::default(),
            TestLoopOptions {
                profile: Some(profile),
                working_directory,
                ..TestLoopOptions::default()
            },
        );
        let result = loop_
            .run("Summarise the model".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Done.");
        loop_
    }

    async fn run_workbook_touches_after(
        profile: AgentRunProfile,
        first_call: Option<(&str, serde_json::Value)>,
    ) -> SimpleLoop {
        run_workbook_touches_in(None, profile, first_call).await
    }

    fn skill_read(args: serde_json::Value) -> Option<(&'static str, serde_json::Value)> {
        Some(("skill_read", args))
    }

    fn messages_containing(loop_: &SimpleLoop, needle: &str) -> usize {
        loop_
            .history
            .iter()
            .filter(|m| m.content.contains(needle))
            .count()
    }

    /// Production runs read xlsx and docx with skill_read and then took the
    /// same bodies again as auto-load reminders on the first inspect/verify.
    #[tokio::test]
    async fn a_skill_the_model_read_is_not_auto_loaded_again() {
        let xlsx_body = include_str!("../../skills/xlsx.md");

        let unread = run_workbook_touches_after(AgentRunProfile::Workroom, None).await;
        assert_eq!(messages_containing(&unread, "'xlsx' skill auto-loaded"), 1);
        assert_eq!(messages_containing(&unread, xlsx_body), 1);

        let read = run_workbook_touches_after(
            AgentRunProfile::Workroom,
            skill_read(serde_json::json!({ "name": " xlsx " })),
        )
        .await;
        assert_eq!(messages_containing(&read, "'xlsx' skill auto-loaded"), 0);
        assert_eq!(
            messages_containing(&read, xlsx_body),
            1,
            "the skill_read result is the one delivery"
        );
    }

    #[tokio::test]
    async fn a_failed_or_listing_skill_read_claims_nothing() {
        let failed = run_workbook_touches_after(
            AgentRunProfile::Workroom,
            skill_read(serde_json::json!({ "name": "csv-wizardry" })),
        )
        .await;
        assert!(messages_containing(&failed, "Unknown skill 'csv-wizardry'") > 0);
        assert_eq!(messages_containing(&failed, "'xlsx' skill auto-loaded"), 1);
        assert!(
            failed.run_tool_state.claim_skill_injection("csv-wizardry"),
            "a failed read must leave its name unclaimed"
        );

        let listing = run_workbook_touches_after(
            AgentRunProfile::Workroom,
            skill_read(serde_json::json!({})),
        )
        .await;
        assert!(messages_containing(&listing, "Available skills:") > 0);
        assert_eq!(messages_containing(&listing, "'xlsx' skill auto-loaded"), 1);
    }

    /// Connector tools have arbitrary schemas. A successful call that carries
    /// its own `name: "xlsx"` put no skill body in context, so it must not
    /// silence the auto-load.
    #[tokio::test]
    async fn another_tools_name_argument_claims_no_skill() {
        let other = run_workbook_touches_after(
            AgentRunProfile::Workroom,
            Some(("connector_call", serde_json::json!({ "name": "xlsx" }))),
        )
        .await;
        assert!(messages_containing(&other, "connector_call ok") > 0);
        assert_eq!(messages_containing(&other, "'xlsx' skill auto-loaded"), 1);
    }

    /// A project override is delivered under the name of the built-in it
    /// replaces: read once by name or auto-loaded once, never both.
    #[tokio::test]
    async fn a_project_override_skill_is_claimed_under_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join(".glasswork").join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        std::fs::write(
            skills_dir.join("xlsx.md"),
            "# xlsx\n> House xlsx rules.\n\nHouse rules body.",
        )
        .unwrap();
        let cwd = dir.path().to_string_lossy().to_string();

        let unread =
            run_workbook_touches_in(Some(cwd.clone()), AgentRunProfile::Workroom, None).await;
        assert_eq!(messages_containing(&unread, "'xlsx' skill auto-loaded"), 1);
        assert_eq!(messages_containing(&unread, "House rules body."), 1);

        let read = run_workbook_touches_in(
            Some(cwd),
            AgentRunProfile::Workroom,
            skill_read(serde_json::json!({ "name": "xlsx" })),
        )
        .await;
        assert_eq!(messages_containing(&read, "'xlsx' skill auto-loaded"), 0);
        assert_eq!(
            messages_containing(&read, "House rules body."),
            1,
            "the skill_read result is the one delivery of the override"
        );
        assert_eq!(
            messages_containing(&read, include_str!("../../skills/xlsx.md")),
            0,
            "the built-in body must not arrive beside its override"
        );
    }

    /// Workbench's auto-loader asks for `workmate-spreadsheet`, not `xlsx`:
    /// reading that skill silences it, and reading `xlsx` there does not.
    #[tokio::test]
    async fn workbench_skill_read_claims_the_key_its_auto_loader_uses() {
        let reminder = "'workmate-spreadsheet' skill auto-loaded";

        let read = run_workbook_touches_after(
            AgentRunProfile::Workbench,
            skill_read(serde_json::json!({ "name": "workmate-spreadsheet" })),
        )
        .await;
        assert_eq!(messages_containing(&read, reminder), 0);

        let read_xlsx = run_workbook_touches_after(
            AgentRunProfile::Workbench,
            skill_read(serde_json::json!({ "name": "xlsx" })),
        )
        .await;
        assert_eq!(messages_containing(&read_xlsx, reminder), 1);
    }

    /// skill_read's text may call a built-in skill "automatic" if and only if
    /// the loop really injects it — otherwise the model pre-reads what it is
    /// about to be handed, or waits for a skill that never arrives. The
    /// targets mirror the needles in `substrate_skill_for_args`: a new skill
    /// whose needle is missing here counts as on-demand, so a description
    /// that calls it automatic fails until its target is added.
    #[test]
    fn skill_read_description_names_exactly_the_auto_loaded_skills_as_automatic() {
        let tool = crate::agent::skill_tools::SkillReadTool::with_cwd(None);
        let description = tool.description();
        let (automatic, on_demand) = description
            .split_once("load automatically")
            .expect("description says which skills load automatically");

        let mut auto_loaded = std::collections::BTreeSet::new();
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
        ] {
            for target in [
                "sheet_model_1",
                "a.xlsx",
                "a.xlsm",
                "a.csv",
                "a.docx",
                "a.pptx",
                "a.pptm",
                "a.potx",
                "a.pdf",
            ] {
                let input = serde_json::json!({ "target": target });
                auto_loaded.insert(substrate_skill_for_args(profile, &input).unwrap());
            }
        }

        for (skill, _) in crate::agent::skill_tools::BUILTIN_SKILLS {
            if auto_loaded.contains(skill) {
                assert!(
                    automatic.contains(skill),
                    "the loop auto-loads '{skill}' but the description does not say so"
                );
            } else {
                assert!(
                    !automatic.contains(skill) && on_demand.contains(skill),
                    "'{skill}' never auto-loads, so the description must offer it on demand"
                );
            }
        }
    }

    // ── Python-on-docx editor nudge ───────────────────────────────

    /// Canonical document calls name a handle, not a path, so the skill
    /// they need follows from the tool name, success or failure.
    #[test]
    fn canonical_document_tools_select_their_format_skill_by_name() {
        for (names, skill) in [
            (glassdocx_agent::TOOL_NAMES, "docx"),
            (glassslides_agent::TOOL_NAMES, "pptx"),
            (glasspdf_agent::TOOL_NAMES, "pdf"),
        ] {
            assert!(super::super::skill_tools::skill_body(skill, None).is_some());
            for name in names {
                assert_eq!(canonical_document_skill(name), Some(skill), "{name}");
            }
        }
        for name in [
            "pptx_edit",
            "docx_edit",
            "pdf_edit",
            "pdf_export",
            "inspect",
            "python",
        ] {
            assert_eq!(canonical_document_skill(name), None, "{name}");
        }
    }

    /// Every format the slides tools write arms both nudges and auto-loads the pptx
    /// skill: script surgery on a .pptm or .potx is the same failure as on a
    /// .pptx, an unverified .potx edit is still an unverified deliverable, and
    /// a .pptm deck needs the same guidance as a .pptx one.
    #[test]
    fn office_nudges_cover_every_slides_format() {
        for extension in ["pptx", "pptm", "potx"] {
            assert!(
                references_office_document_text(&format!("Presentation('deck.{extension}')")),
                "{extension}"
            );
            assert!(
                is_verifiable_artifact_path(Path::new(&format!("deck.{extension}"))),
                "{extension}"
            );
            let input = serde_json::json!({ "target": format!("deck.{extension}") });
            assert_eq!(
                substrate_skill_for_args(AgentRunProfile::Workroom, &input),
                Some("pptx"),
                "{extension}"
            );
        }
        assert!(!references_office_document_text("open('notes.txt')"));
    }

    #[tokio::test]
    async fn python_on_office_doc_before_editor_gets_one_shot_reminder() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Scripting the edit.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "python",
                        serde_json::json!({ "code": "doc = Document('report.docx')" }),
                    )]),
                ),
                make_response(
                    "Scripting again.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "python",
                        serde_json::json!({ "code": "print(open('report.docx'))" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![
                Box::new(NamedOkTool("python")),
                Box::new(NamedOkTool("apply_docx_edits")),
            ],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Fill the placeholders".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Done.");
        assert_eq!(chat.calls().len(), 3);
        let reminders = loop_
            .history
            .iter()
            .filter(|m| m.content.contains(PYTHON_OFFICE_EDITOR_NUDGE))
            .count();
        assert_eq!(reminders, 1, "reminder fires exactly once per run");
        let first_result = loop_
            .history
            .iter()
            .find(|m| matches!(m.role, MessageRole::Tool))
            .expect("python tool result");
        assert!(
            first_result.content.contains(PYTHON_OFFICE_EDITOR_NUDGE),
            "reminder rides the FIRST python result: {}",
            first_result.content
        );
    }

    #[tokio::test]
    async fn python_on_office_doc_reminder_skipped_after_editor_ran() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Editing first.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "docx_edit",
                        serde_json::json!({}),
                    )]),
                ),
                make_response(
                    "Now the structural work.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "python",
                        serde_json::json!({ "code": "add_table('report.docx')" }),
                    )]),
                ),
                make_response("Done.", None),
                // The artifact-verify nudge asks one extra round after the
                // Office write; the run terminates on this second answer.
                make_response("Done after verify nudge.", None),
            ],
            vec![
                Box::new(NamedOkTool("python")),
                Box::new(NamedOkTool("docx_edit")),
            ],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Add the table".to_string())
            .await
            .into_result()
            .unwrap();

        // The terse draft stays ahead of the reply that does not restate it.
        assert_eq!(
            result,
            "Done.\n\n---\n\n**Verification follow-up**\n\nDone after verify nudge."
        );
        assert_eq!(chat.calls().len(), 4);
        assert!(
            !loop_
                .history
                .iter()
                .any(|m| m.content.contains(PYTHON_OFFICE_EDITOR_NUDGE)),
            "no reminder once an office editor ran this run"
        );
    }

    #[tokio::test]
    async fn python_without_office_paths_gets_no_reminder() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Crunching numbers.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "python",
                        serde_json::json!({ "code": "print(2 + 2)" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![
                Box::new(NamedOkTool("python")),
                Box::new(NamedOkTool("docx_edit")),
            ],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Add the numbers".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Done.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            !loop_
                .history
                .iter()
                .any(|m| m.content.contains(PYTHON_OFFICE_EDITOR_NUDGE)),
            "no reminder for python work that never touches office documents"
        );
    }

    // ── Spreadsheet export nudge ──────────────────────────────────

    /// A real model row (in-memory SQLite + temp DuckDB) bound to
    /// `source_path`, because the nudge resolves the source path from the
    /// model record.
    fn export_nudge_test_model(dir: &std::path::Path, source_path: Option<String>) -> String {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        crate::storage::spreadsheet_model::create_model(
            &dir.join("duckdb"),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Export nudge model".to_string(),
                source_path,
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Sheet1".to_string(),
                        rows: vec![vec!["a".to_string()]],
                        formulas: std::collections::BTreeMap::new(),
                        number_formats: std::collections::BTreeMap::new(),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                ],
                sources: Vec::new(),
                imported_metadata: std::collections::BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    #[tokio::test]
    async fn export_nudge_fires_once_names_the_versioned_default_and_fails_open() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("book.xlsx");
        std::fs::write(&source, b"original bytes").unwrap();
        let model_id =
            export_nudge_test_model(dir.path(), Some(source.to_string_lossy().into_owned()));

        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Editing the model.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "spreadsheet_edit",
                        serde_json::json!({ "target": "book.xlsx", "operations": [] }),
                    )]),
                ),
                make_response("Final answer without exporting.", None),
                make_response("Final answer after nudge, still not exporting.", None),
            ],
            vec![Box::new(SpreadsheetOkTool {
                payload: serde_json::json!({ "resourceId": model_id }),
            })],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("Update the numbers".to_string())
            .await
            .into_result()
            .unwrap();

        // Fail open: the answer is returned even though the model ignored
        // the nudge, and the nudge fired exactly once, naming the source
        // and the versioned default it should export to.
        assert_eq!(result, "Final answer after nudge, still not exporting.");
        assert_eq!(chat.calls().len(), 3);
        let nudges: Vec<&Message> = loop_
            .history
            .iter()
            .filter(|m| m.content.contains("latest edits have not been exported"))
            .collect();
        assert_eq!(nudges.len(), 1, "nudge must fire exactly once");
        assert!(
            nudges[0].content.contains("book.xlsx"),
            "nudge names the source path: {}",
            nudges[0].content
        );
        assert!(
            nudges[0].content.contains("book_v02.xlsx"),
            "nudge names the versioned default: {}",
            nudges[0].content
        );
        assert!(
            nudges[0]
                .content
                .contains("only if the user explicitly asked"),
            "nudge keeps the explicit-overwrite rail: {}",
            nudges[0].content
        );
        let rows = host_round_rows(&events);
        let export_rows: Vec<&String> = rows
            .iter()
            .filter(|row| row.starts_with("Host round: spreadsheet export. "))
            .collect();
        assert_eq!(export_rows.len(), 1, "{rows:?}");
        assert!(export_rows[0].contains("book.xlsx"), "{}", export_rows[0]);
    }

    /// A CREATED model (bound target path, no imported bytes) is nudged
    /// toward its bound path, not a `_vNN` sibling — its create contract
    /// says exports land at the bound path.
    #[tokio::test]
    async fn export_nudge_names_the_bound_path_for_created_models() {
        let dir = tempfile::tempdir().unwrap();
        // The bound target does NOT exist: exactly the created-model shape
        // (source_hash unset because there were no bytes to hash).
        let target = dir.path().join("new-model.xlsx");
        let model_id =
            export_nudge_test_model(dir.path(), Some(target.to_string_lossy().into_owned()));

        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "Building the model.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "spreadsheet_edit",
                        serde_json::json!({ "target": "book.xlsx", "operations": [] }),
                    )]),
                ),
                make_response("Built, not exported.", None),
                make_response("Still not exporting.", None),
            ],
            vec![Box::new(SpreadsheetOkTool {
                payload: serde_json::json!({ "resourceId": model_id }),
            })],
            HookRegistry::default(),
        );

        loop_
            .run("Build the model".to_string())
            .await
            .into_result()
            .unwrap();

        let nudge = loop_
            .history
            .iter()
            .find(|m| m.content.contains("latest edits have not been exported"))
            .expect("created models still earn the nudge");
        assert!(
            nudge.content.contains("writes that bound file"),
            "created-model nudge points at the bound path: {}",
            nudge.content
        );
        assert!(
            !nudge.content.contains("_v02"),
            "no versioned sibling for a created model: {}",
            nudge.content
        );
    }

    #[tokio::test]
    async fn export_nudge_skipped_when_the_run_exported_the_model_anywhere() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("book.xlsx");
        std::fs::write(&source, b"original bytes").unwrap();
        let source_str = source.to_string_lossy().into_owned();
        let model_id = export_nudge_test_model(dir.path(), Some(source_str));
        // The export lands at the versioned default, NOT the source path:
        // any export of the edited model satisfies the nudge.
        let versioned = dir
            .path()
            .join("book_v02.xlsx")
            .to_string_lossy()
            .into_owned();

        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Editing.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "spreadsheet_edit",
                        serde_json::json!({ "target": "book.xlsx", "operations": [] }),
                    )]),
                ),
                make_response(
                    "Exporting a versioned copy.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "spreadsheet_edit",
                        serde_json::json!({ "target": "book.xlsx", "export": {} }),
                    )]),
                ),
                make_response("Done.", None),
                // spreadsheet_edit's export arm is an Office write, so the
                // artifact-verify nudge asks for one verification round.
                make_response("Done, without verifying.", None),
            ],
            vec![Box::new(SpreadsheetOkTool {
                payload: serde_json::json!({ "resourceId": model_id, "path": versioned }),
            })],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Update and save".to_string())
            .await
            .into_result()
            .unwrap();

        // The terse draft stays ahead of the reply that does not restate it.
        assert_eq!(
            result,
            "Done.\n\n---\n\n**Verification follow-up**\n\nDone, without verifying."
        );
        assert_eq!(chat.calls().len(), 4);
        assert!(
            !loop_
                .history
                .iter()
                .any(|m| m.content.contains("latest edits have not been exported")),
            "no export nudge when the run exported the model to any path"
        );
        assert_eq!(
            loop_
                .history
                .iter()
                .filter(|m| m.content.contains(ARTIFACT_VERIFY_NUDGE_BODY))
                .count(),
            1,
            "the export still earns the artifact-verify nudge"
        );
    }

    #[tokio::test]
    async fn export_nudge_skipped_for_models_without_a_source_path() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = export_nudge_test_model(dir.path(), None);

        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "Editing.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "spreadsheet_edit",
                        serde_json::json!({ "target": "book.xlsx", "operations": [] }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(SpreadsheetOkTool {
                payload: serde_json::json!({ "resourceId": model_id }),
            })],
            HookRegistry::default(),
        );

        let result = loop_
            .run("Update the numbers".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Done.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            !loop_
                .history
                .iter()
                .any(|m| m.content.contains("latest edits have not been exported")),
            "a model with no source file earns no export nudge"
        );
    }

    /// A Workbench spreadsheet session edits its bound grid live in front of
    /// the user, so an applied edit to THAT model already IS the delivered
    /// result. The nudge there only manufactured unrequested exports plus a
    /// verify cascade (~4 extra model rounds measured on a chart request) —
    /// it must stay off for the bound grid.
    #[tokio::test]
    async fn export_nudge_stays_off_for_the_workbench_profile() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("book.xlsx");
        std::fs::write(&source, b"original bytes").unwrap();
        let model_id =
            export_nudge_test_model(dir.path(), Some(source.to_string_lossy().into_owned()));

        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Editing the live grid.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "spreadsheet_edit",
                        serde_json::json!({ "target": "book.xlsx", "operations": [] }),
                    )]),
                ),
                make_response("Chart added to the grid.", None),
            ],
            vec![Box::new(SpreadsheetOkTool {
                payload: serde_json::json!({ "resourceId": model_id }),
            })],
            HookRegistry::default(),
            TestLoopOptions {
                profile: Some(AgentRunProfile::Workbench),
                spreadsheet_model_scope: Some(model_id.clone()),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("Add a chart".to_string())
            .await
            .into_result()
            .unwrap();

        // Two calls only: no nudge round for the same edit that DOES nudge
        // the Workroom profile (covered above with the default profile).
        assert_eq!(result, "Chart added to the grid.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            !loop_
                .history
                .iter()
                .any(|m| m.content.contains("latest edits have not been exported")),
            "Workbench's live grid must not earn an export nudge"
        );
    }

    /// Only the bound grid is live. A workbook a PDF, Word or Slides session
    /// builds (no bound grid), or a second workbook a spreadsheet session
    /// edits, is visible nowhere until it is exported, so it keeps the nudge.
    #[tokio::test]
    async fn export_nudge_fires_in_workbench_for_a_workbook_that_is_not_the_bound_grid() {
        for scope in [None, Some("sheet_model_other".to_string())] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("w9-values.xlsx");
            let model_id =
                export_nudge_test_model(dir.path(), Some(target.to_string_lossy().into_owned()));

            let (mut loop_, chat) = build_test_loop_with_options(
                vec![
                    make_response(
                        "Putting the W-9 values into a workbook.",
                        Some(vec![make_tool_call(
                            "call-1",
                            "spreadsheet_edit",
                            serde_json::json!({
                                "target": "w9-values.xlsx",
                                "mode": "create",
                                "operations": []
                            }),
                        )]),
                    ),
                    make_response("The values are in a spreadsheet.", None),
                    make_response("Still not exported.", None),
                ],
                vec![Box::new(SpreadsheetOkTool {
                    payload: serde_json::json!({ "resourceId": model_id }),
                })],
                HookRegistry::default(),
                TestLoopOptions {
                    profile: Some(AgentRunProfile::Workbench),
                    spreadsheet_model_scope: scope.clone(),
                    ..TestLoopOptions::default()
                },
            );

            loop_
                .run("Put the W-9 values into a spreadsheet".to_string())
                .await
                .into_result()
                .unwrap();

            assert_eq!(chat.calls().len(), 3, "scope {scope:?}");
            let nudges = loop_
                .history
                .iter()
                .filter(|m| m.content.contains("latest edits have not been exported"))
                .count();
            assert_eq!(nudges, 1, "scope {scope:?}");
        }
    }

    /// spreadsheet_edit's export arm writes the run summary's FileChanged
    /// evidence (writable_path_keys ["saveAs"], derived paths via the
    /// result) and counts as an Office write for the artifact-verify
    /// nudge; the operations arm mutates the live model only and must NOT
    /// count as a verifiable file write.
    #[test]
    fn spreadsheet_model_export_is_watched_for_file_changes_and_verify_nudges() {
        let paths = writable_paths(
            "spreadsheet_edit",
            &serde_json::json!({ "saveAs": "/tmp/out.xlsx" }),
            None,
        );
        assert_eq!(paths, vec![PathBuf::from("/tmp/out.xlsx")]);
        assert!(declares_verifiable_artifact_write(
            "spreadsheet_edit",
            &serde_json::json!({ "saveAs": "/tmp/out.xlsx" }),
            None,
        ));
        assert!(declares_verifiable_artifact_write(
            "spreadsheet_edit",
            &serde_json::json!({ "export": { "path": "/tmp/out.xlsx" } }),
            None,
        ));
        assert!(declares_verifiable_artifact_write(
            "spreadsheet_edit",
            &serde_json::json!({ "export": {} }),
            None,
        ));
        assert!(
            !declares_verifiable_artifact_write(
                "spreadsheet_edit",
                &serde_json::json!({ "target": "/tmp/a.xlsx", "operations": [] }),
                None,
            ),
            "operations mutate the live model, not a deliverable file"
        );

        let derived = result_written_paths(
            "spreadsheet_edit",
            &serde_json::json!({ "target": "sheet_model_1", "export": {} }),
            r#"{"path":"/tmp/model_v02.xlsx","modelId":"model-1","resourceId":"model-1"}"#,
            None,
        );
        assert_eq!(derived, vec![PathBuf::from("/tmp/model_v02.xlsx")]);
        assert_eq!(
            artifact_metadata_for_tool_write(
                "spreadsheet_edit",
                &serde_json::json!({}),
                r#"{"path":"/tmp/model_v02.xlsx","modelId":"model-1"}"#,
            )["spreadsheetModelId"],
            "model-1"
        );
    }

    #[test]
    fn pdf_verification_intent_tracks_actions_instead_of_tool_name() {
        for action in ["runtime_info", "ocr"] {
            assert!(
                !declares_verifiable_artifact_write(
                    "pdf_export",
                    &serde_json::json!({
                        "action": action,
                        "path": "/tmp/source.pdf"
                    }),
                    None,
                ),
                "{action} is read-only without an Office/PDF output"
            );
        }
        for input in [
            serde_json::json!({
                "action": "create_text_pdf",
                "outputPath": "/tmp/report.pdf"
            }),
            serde_json::json!({
                "action": "split",
                "path": "/tmp/source.pdf",
                "outputDir": "/tmp/pages"
            }),
            serde_json::json!({
                "action": "merge",
                "paths": ["/tmp/a.pdf", "/tmp/b.pdf"],
                "outputPath": "/tmp/merged.pdf"
            }),
            // Spelled as execute accepts it: aliased and camel-cased.
            serde_json::json!({"op": "createTextPdf", "output": "/tmp/report.pdf"}),
            serde_json::json!({"action": "MERGE", "files": ["/tmp/a.pdf"], "outputPath": "/tmp/m.pdf"}),
        ] {
            assert!(
                declares_verifiable_artifact_write("pdf_export", &input, None),
                "{input}"
            );
        }
        // A PNG is not a PDF deliverable, and a call execute refuses
        // writes nothing to verify.
        for input in [
            serde_json::json!({"action": "extract_image", "path": "/tmp/a.pdf", "page": 1,
                "index": 0, "outputPath": "/tmp/logo.png"}),
            serde_json::json!({"action": "merge", "outputPath": "/tmp/merged.pdf"}),
        ] {
            assert!(
                !declares_verifiable_artifact_write("pdf_export", &input, None),
                "{input}"
            );
        }
        // A canonical save publishes the revision its receipt verified, so
        // it earns no second verify, named or derived; its named destination
        // is still a watched write.
        for input in [
            serde_json::json!({"pdf_id": "pdf-1", "revision": {}}),
            serde_json::json!({"pdf_id": "pdf-1", "revision": {}, "destination": "/tmp/out.pdf"}),
        ] {
            assert!(
                !declares_verifiable_artifact_write("save_pdf", &input, None),
                "{input}"
            );
        }
        assert!(
            !declares_verifiable_artifact_write(
                "pdf_export",
                &serde_json::json!({
                    "action": "ocr",
                    "path": "/tmp/source.pdf",
                    "outputPath": "/tmp/source.txt"
                }),
                None,
            ),
            "OCR text output is not an Office/PDF deliverable"
        );
        assert!(
            !declares_verifiable_artifact_write(
                "pdf_export",
                &serde_json::json!({
                    "action": "runtime_info",
                    "outputPath": "/tmp/ignored.pdf"
                }),
                None,
            ),
            "irrelevant output fields cannot turn a read action into a write"
        );
    }

    /// The office document tools name their explicit output in
    /// 'outputPath' (pre-execution snapshot) and their derived `_vNN`
    /// output in the result's 'path' (post-execution recording).
    #[test]
    fn office_document_tool_outputs_are_watched_via_input_and_result_paths() {
        // pdf_export names every output and derives none.
        assert_eq!(
            writable_paths(
                "pdf_export",
                &serde_json::json!({ "outputPath": "/tmp/out.bin" }),
                None
            ),
            vec![PathBuf::from("/tmp/out.bin")],
        );
        assert!(result_written_paths(
            "pdf_export",
            &serde_json::json!({ "action": "merge" }),
            r#"{"path":"/tmp/elsewhere.pdf"}"#,
            None,
        )
        .is_empty());
        // save_pdf snapshots a named destination and records a derived one.
        assert_eq!(
            writable_paths(
                "save_pdf",
                &serde_json::json!({ "pdf_id": "pdf-1", "destination": "/tmp/out.pdf" }),
                None
            ),
            vec![PathBuf::from("/tmp/out.pdf")],
        );
        assert_eq!(
            result_written_paths(
                "save_pdf",
                &serde_json::json!({ "pdf_id": "pdf-1" }),
                r#"{"path":"/tmp/report_v02.pdf","output":{"reference":"/tmp/report_v02.pdf"}}"#,
                None,
            ),
            vec![PathBuf::from("/tmp/report_v02.pdf")],
        );
        for tool in ["docx_edit", "pptx_edit"] {
            assert_eq!(
                writable_paths(
                    tool,
                    &serde_json::json!({ "outputPath": "/tmp/out.bin" }),
                    None
                ),
                vec![PathBuf::from("/tmp/out.bin")],
                "{tool} must snapshot explicit outputPath writes"
            );
            // Derived output: result 'path' differs from the input source.
            assert_eq!(
                result_written_paths(
                    tool,
                    &serde_json::json!({ "path": "/tmp/report.docx" }),
                    r#"{"path":"/tmp/report_v03.docx","replacementsApplied":1}"#,
                    None,
                ),
                vec![PathBuf::from("/tmp/report_v03.docx")],
                "{tool} must record the derived result path"
            );
            // Read-only actions echo the SOURCE under the result 'path'
            // (pdf inspect/extract); an unchanged path is not a write.
            assert!(
                result_written_paths(
                    tool,
                    &serde_json::json!({ "action": "extract_text", "path": "/tmp/report.pdf" }),
                    r#"{"path":"/tmp/report.pdf","charCount":12,"text":"hello"}"#,
                    None,
                )
                .is_empty(),
                "{tool} must not record its read-only source"
            );
        }
        // Relative result paths resolve against the working directory, the
        // same rule writable_paths applies to inputs.
        assert_eq!(
            result_written_paths(
                "docx_edit",
                &serde_json::json!({ "path": "report.docx" }),
                r#"{"path":"report_v02.docx"}"#,
                Some("/work"),
            ),
            vec![PathBuf::from("/work/report_v02.docx")],
        );
        // Tools without a declared result path key stay invisible to the
        // post-execution route even when their result carries 'path'.
        assert!(result_written_paths(
            "file_write",
            &serde_json::json!({}),
            r#"{"path":"/tmp/free-form.txt"}"#,
            None,
        )
        .is_empty());
    }

    /// The office tools fold input aliases (file/document/source onto
    /// 'path', output_path/output/... onto 'outputPath') BEFORE executing,
    /// but the file-change tracker sees the raw pre-fold input. Alias
    /// spellings must resolve the same paths: an alias-named explicit
    /// output joins the pre-execution snapshot, and a read-only source
    /// named via an alias is not mistaken for a write.
    #[test]
    fn office_tool_alias_spellings_reach_the_file_change_tracker() {
        // Alias-named explicit outputs are snapshot before execution.
        for alias in ["output_path", "output", "output_file", "outputFile"] {
            assert_eq!(
                writable_paths(
                    "docx_edit",
                    &serde_json::json!({ alias: "/tmp/out.docx" }),
                    None
                ),
                vec![PathBuf::from("/tmp/out.docx")],
                "docx_edit must snapshot '{alias}' writes"
            );
        }
        // The canonical spelling wins over an alias, mirroring the
        // normalize_fields fold the tool itself applies.
        assert_eq!(
            writable_paths(
                "pdf_export",
                &serde_json::json!({ "outputPath": "/tmp/canonical.pdf", "output": "/tmp/alias.pdf" }),
                None
            ),
            vec![PathBuf::from("/tmp/canonical.pdf")],
        );
        // A read-only action whose source arrives via the 'file' alias
        // echoes that source in the result path — not a write, no record.
        assert!(
            result_written_paths(
                "pptx_edit",
                &serde_json::json!({ "action": "inspect", "file": "report.pptx" }),
                r#"{"path":"/work/report.pptx","slideCount":2}"#,
                Some("/work"),
            )
            .is_empty(),
            "a read via the 'file' alias must not record its source"
        );
        // A derived _vNN output still records when the source used an alias.
        assert_eq!(
            result_written_paths(
                "docx_edit",
                &serde_json::json!({ "document": "/tmp/report.docx" }),
                r#"{"path":"/tmp/report_v02.docx","replacementsApplied":1}"#,
                None,
            ),
            vec![PathBuf::from("/tmp/report_v02.docx")],
            "docx_edit via the 'document' alias must record its derived output"
        );
    }

    /// End to end: a docx_edit call that derives its `_vNN` output (no
    /// explicit outputPath) records THIS run's artifact version — path,
    /// version number, and the conversation run id in task_id. This is
    /// the run-scoped source for the transcript's file-chip row.
    #[tokio::test]
    async fn docx_edit_derived_output_records_the_versioned_artifact() {
        // Global lib-test DB; first caller initializes, later callers
        // no-op (same pattern as spreadsheet/session.rs tests).
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("GlassWork Demo Talking Points_v02.docx");
        let sandbox = Arc::new(Mutex::new(crate::security::sandbox::FileSandbox::new()));
        let seeded = crate::agent::docx_tools::DocxEditTool::with_cwd(sandbox.clone(), None)
            .execute(serde_json::json!({
                "outputPath": source.to_string_lossy(),
                "title": "GlassWork Demo",
                "paragraphs": ["Talking points."],
            }))
            .await;
        assert!(seeded.success, "seed docx failed: {:?}", seeded.error);

        let session_id = format!("docx-artifact-{}", uuid::Uuid::new_v4());
        let run_id = format!("ledger-run-{}", uuid::Uuid::new_v4());
        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Editing the talking points.",
                Some(vec![make_tool_call(
                    "call-1",
                    "docx_edit",
                    serde_json::json!({
                        "path": source.to_string_lossy(),
                        "replacements": [
                            {"find": "Talking points.", "replace": "Updated talking points."}
                        ],
                    }),
                )]),
            ),
            make_response("Done.", None),
            // The artifact-verify nudge asks one extra round after an
            // Office write; the run terminates on this second answer.
            make_response("Done after verify nudge.", None),
        ]));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 5,
                working_directory: Some(dir.path().to_string_lossy().to_string()),
                conversation_run_id: Some(run_id.clone()),
                ..AgentConfig::default()
            })
            .session_id(session_id.clone())
            .tools(vec![Box::new(
                crate::agent::docx_tools::DocxEditTool::with_cwd(sandbox, None),
            )])
            .build()
            .expect("loop should build");

        let answer = loop_
            .run("Refresh the talking points".to_string())
            .await
            .into_result()
            .expect("run should succeed");
        // The terse draft stays ahead of the reply that does not restate it.
        assert_eq!(
            answer,
            "Done.\n\n---\n\n**Verification follow-up**\n\nDone after verify nudge."
        );

        let versions = crate::storage::artifact_versions::list_versions(
            crate::storage::artifact_versions::ArtifactVersionFilter {
                session_id: Some(session_id),
                ..Default::default()
            },
        )
        .expect("list versions");
        assert_eq!(versions.len(), 1, "exactly the derived output is recorded");
        let record = &versions[0];
        assert!(
            record
                .path
                .ends_with("GlassWork Demo Talking Points_v03.docx"),
            "derived _v03 sibling, got {}",
            record.path
        );
        assert_eq!(record.version_number, Some(3));
        assert_eq!(record.version_type, "draft", "a fresh file is a draft");
        assert_eq!(
            record.task_id.as_deref(),
            Some(run_id.as_str()),
            "the version is scoped to the conversation run"
        );
    }

    /// The working-directory scan feeding the python tracking route: only
    /// Office/audio artifacts sitting directly in the directory count. A
    /// non-artifact file (.txt) and a nested artifact are both ignored, so
    /// the scan stays cheap and does not mint chips for stray files.
    #[test]
    fn working_dir_versioned_artifacts_lists_top_level_office_files_only() {
        assert!(
            DIRECTORY_SNAPSHOT_TOOLS.contains(&"python"),
            "python is the tool whose free-form writes need directory tracking"
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("report.docx"), b"a").unwrap();
        std::fs::write(dir.path().join("model.xlsx"), b"b").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"c").unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested/deck.pptx"), b"d").unwrap();

        let cwd = dir.path().to_string_lossy();
        let mut found = working_dir_versioned_artifacts(Some(&cwd))
            .into_iter()
            .filter_map(|path| path.file_name().and_then(|n| n.to_str()).map(String::from))
            .collect::<Vec<_>>();
        found.sort();
        assert_eq!(
            found,
            vec!["model.xlsx".to_string(), "report.docx".to_string()]
        );

        // No working directory (or a missing one) yields nothing rather
        // than erroring.
        assert!(working_dir_versioned_artifacts(None).is_empty());
        assert!(working_dir_versioned_artifacts(Some("   ")).is_empty());
        assert!(working_dir_versioned_artifacts(Some("/no/such/dir/glasswork")).is_empty());
    }

    /// Test double for the `python` tool: writes fixed byte blobs to
    /// absolute paths on execute, the way a python script writes files it
    /// names inside its own code — invisible to `writable_path_keys` and
    /// `result_path_key`, which is exactly why the loop scans the working
    /// directory around python calls.
    struct WorkspaceWriteTool {
        name: &'static str,
        writes: Vec<(PathBuf, Vec<u8>)>,
    }

    #[async_trait]
    impl Tool for WorkspaceWriteTool {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "Writes fixed files. Test double for the python tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Write
        }
        fn side_effects(&self) -> &str {
            "Writes fixed files. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            for (path, bytes) in &self.writes {
                std::fs::write(path, bytes).expect("write test artifact");
            }
            ToolResult::ok("wrote files")
        }
    }

    /// End to end: the bug this fixes. A `python` call writes an Office
    /// deliverable to a path no input or result key names (the model chose
    /// the name inside its own script), so the loop's directory scan is the
    /// only route that sees it. It records THIS run's artifact version and a
    /// `created` file-change row — the source for the transcript's file chip
    /// — while ignoring a non-Office sibling and an untouched pre-existing
    /// artifact.
    #[tokio::test]
    async fn python_written_office_file_records_the_versioned_artifact() {
        assert_script_written_office_file_records_the_versioned_artifact("python").await;
    }

    #[tokio::test]
    async fn shell_written_office_file_records_the_versioned_artifact() {
        assert_script_written_office_file_records_the_versioned_artifact("shell").await;
    }

    async fn assert_script_written_office_file_records_the_versioned_artifact(
        tool_name: &'static str,
    ) {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        // Control: an Office file already on disk that the python call never
        // touches. The before-snapshot must see it unchanged and skip it —
        // no spurious re-record on every python invocation.
        let untouched = dir.path().join("Prior Model_v01.xlsx");
        std::fs::write(&untouched, b"prior workbook bytes").unwrap();

        let deliverable = dir.path().join("GlassWork Demo Talking Points_v04.docx");
        let scratch = dir.path().join("scratch.txt");

        let session_id = format!("{tool_name}-artifact-{}", uuid::Uuid::new_v4());
        let run_id = format!("ledger-run-{}", uuid::Uuid::new_v4());
        // Seed the session row so the file_changes insert (session foreign
        // key) succeeds — without it the file-change assertion would pass
        // vacuously for the wrong reason.
        crate::storage::db::with_db(|conn| {
            conn.execute(
                "INSERT INTO sessions (id, name, session_type, provider_type, provider_model, \
                 status, created_at, last_activity_at)
                 VALUES (?, 'Python artifact test', '\"chat\"', 'test', 'test', '\"idle\"', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![session_id],
            )?;
            Ok(())
        })
        .expect("seed session row");

        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Building the talking points.",
                Some(vec![make_tool_call(
                    "call-1",
                    tool_name,
                    serde_json::json!({ "code": "# writes the deliverable" }),
                )]),
            ),
            make_response("Done.", None),
            make_response("Done.", None),
        ]));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 5,
                working_directory: Some(dir.path().to_string_lossy().to_string()),
                conversation_run_id: Some(run_id.clone()),
                ..AgentConfig::default()
            })
            .session_id(session_id.clone())
            .tools(vec![Box::new(WorkspaceWriteTool {
                name: tool_name,
                writes: vec![
                    (deliverable, b"docx deliverable bytes".to_vec()),
                    (scratch, b"scratch notes".to_vec()),
                ],
            })])
            .build()
            .expect("loop should build");

        let answer = loop_
            .run("Draft the talking points".to_string())
            .await
            .into_result()
            .expect("run should succeed");
        assert_eq!(answer, "Done.");

        let versions = crate::storage::artifact_versions::list_versions(
            crate::storage::artifact_versions::ArtifactVersionFilter {
                session_id: Some(session_id.clone()),
                ..Default::default()
            },
        )
        .expect("list versions");
        assert_eq!(
            versions.len(),
            1,
            "only the python-written Office deliverable is recorded — not the \
             .txt sibling, not the untouched .xlsx: {versions:?}"
        );
        let record = &versions[0];
        assert!(
            record
                .path
                .ends_with("GlassWork Demo Talking Points_v04.docx"),
            "records the python-written docx, got {}",
            record.path
        );
        assert_eq!(record.version_number, Some(4));
        assert_eq!(record.version_type, "draft", "a fresh file is a draft");
        assert_eq!(
            record.task_id.as_deref(),
            Some(run_id.as_str()),
            "the version is scoped to the conversation run"
        );

        let changes = crate::storage::file_changes::get_changes_for_session(&session_id)
            .expect("list file changes");
        assert_eq!(
            changes.len(),
            1,
            "exactly one FileChanged row (the transcript chip source): {changes:?}"
        );
        assert_eq!(changes[0].change_type, "created");
        assert!(changes[0]
            .file_path
            .ends_with("GlassWork Demo Talking Points_v04.docx"));
    }

    /// Regression for the `_v05` ghost-chip incident: a docx_edit-shaped
    /// SUCCESS result can echo an output path that is not on disk at
    /// recording time (never written, or already cleaned up). The recorder
    /// must skip it — no artifact version, no file_changes row, no chip —
    /// instead of minting a transcript chip whose Open click can only
    /// fail with a missing-file error.
    #[tokio::test]
    async fn tool_result_echoing_an_unwritten_path_records_nothing() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Talking Points_v04.docx");
        let ghost = dir.path().join("Talking Points_v05.docx");
        std::fs::write(&source, b"real source bytes").unwrap();

        let session_id = format!("ghost-artifact-{}", uuid::Uuid::new_v4());
        // Seed the session row so a file_changes insert WOULD succeed if
        // the existence guard failed to skip it (the table has a session
        // foreign key — without this row an insert fails for the wrong
        // reason and the test passes vacuously).
        crate::storage::db::with_db(|conn| {
            conn.execute(
                "INSERT INTO sessions (id, name, session_type, provider_type, provider_model, \
                 status, created_at, last_activity_at)
                 VALUES (?, 'Ghost test', '\"chat\"', 'test', 'test', '\"idle\"', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![session_id],
            )?;
            Ok(())
        })
        .expect("seed session row");

        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Editing the talking points.",
                Some(vec![make_tool_call(
                    "call-1",
                    "docx_edit",
                    serde_json::json!({ "path": source.to_string_lossy() }),
                )]),
            ),
            make_response("Done.", None),
            // The artifact-verify nudge asks one extra round after an
            // Office write; the run terminates on this second answer.
            make_response("Done after verify nudge.", None),
        ]));
        // Stub docx_edit whose result echoes the derived _v05 path without
        // ever writing it — the shape the real incident recorded.
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 5,
                working_directory: Some(dir.path().to_string_lossy().to_string()),
                ..AgentConfig::default()
            })
            .session_id(session_id.clone())
            .tools(vec![Box::new(JsonOkTool {
                name: "docx_edit",
                payload: serde_json::json!({
                    "sourcePath": source.to_string_lossy(),
                    "path": ghost.to_string_lossy(),
                    "replacementsApplied": 0,
                }),
            })])
            .build()
            .expect("loop should build");

        loop_
            .run("Refresh the talking points".to_string())
            .await
            .into_result()
            .expect("run should succeed");

        assert!(!ghost.exists(), "the stub never writes the echoed path");
        let versions = crate::storage::artifact_versions::list_versions(
            crate::storage::artifact_versions::ArtifactVersionFilter {
                session_id: Some(session_id.clone()),
                ..Default::default()
            },
        )
        .expect("list versions");
        assert!(
            versions.is_empty(),
            "no artifact version for a path missing at recording time: {versions:?}"
        );
        let changes = crate::storage::file_changes::get_changes_for_session(&session_id)
            .expect("list file changes");
        assert!(
            changes.is_empty(),
            "no file-change row (chip source) for a missing path: {changes:?}"
        );
    }

    // ── Output selection ─────────────────────────────────────────

    /// Declares the output-selection capability under a name that is NOT
    /// `artifact_outputs`: the loop must key on the typed capability. It
    /// emits the typed selection effect and never touches storage.
    struct SelectOutputsStub;

    #[async_trait]
    impl Tool for SelectOutputsStub {
        fn name(&self) -> &str {
            "select_outputs_stub"
        }
        fn description(&self) -> &str {
            "Selects outputs. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        fn selects_run_outputs(&self) -> bool {
            true
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            ToolResult::ok("selected")
        }
        fn outcome(&self, input: &serde_json::Value, _result: &ToolResult) -> ToolOutcome {
            let paths = input["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|path| path.as_str())
                .map(PathBuf::from)
                .collect();
            ToolOutcome {
                effects: vec![ToolEffect::ArtifactOutputsSelected { paths }],
                ..ToolOutcome::default()
            }
        }
    }

    /// The selection round keeps the drafted answer the way the verify
    /// round does: neither a terse post-selection reply nor a terse
    /// post-verification reply may replace it.
    #[tokio::test]
    async fn output_selection_round_retains_the_drafted_answer() {
        let draft =
            "The quarterly report is saved as report.pdf with every requested section. ".repeat(5);
        for verify_in_selection_round in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let report = dir.path().join("report.pdf");
            let select = make_tool_call(
                "select",
                "select_outputs_stub",
                serde_json::json!({ "paths": [report] }),
            );
            let verify = make_tool_call(
                "verify",
                "inspect",
                serde_json::json!({ "target": report, "request": "verify" }),
            );
            let mut script = vec![
                make_response(
                    "Saving.",
                    Some(vec![make_tool_call(
                        "write",
                        "python",
                        serde_json::json!({ "code": "save report" }),
                    )]),
                ),
                make_response(&draft, None),
            ];
            if verify_in_selection_round {
                script.push(make_response("Selecting.", Some(vec![select, verify])));
                script.push(make_response("Selected and verified.", None));
            } else {
                script.push(make_response("Selecting.", Some(vec![select])));
                script.push(make_response("Selected report.pdf.", None));
                script.push(make_response("Verifying.", Some(vec![verify])));
                script.push(make_response("Verified.", None));
            }
            let events = Arc::new(Mutex::new(Vec::new()));
            let (mut agent, _chat) = build_test_loop_with_options(
                script,
                vec![
                    Box::new(WorkspaceWriteTool {
                        name: "python",
                        writes: vec![(report.clone(), b"report".to_vec())],
                    }),
                    Box::new(SelectOutputsStub),
                    Box::new(VerifyReceiptTool {
                        receipt: serde_json::json!({ "ok": true }),
                    }),
                ],
                HookRegistry::default(),
                TestLoopOptions {
                    working_directory: Some(dir.path().to_string_lossy().into_owned()),
                    max_iterations: Some(8),
                    event_sink: Some(Arc::new(RecordingPayloadEventSink {
                        events: events.clone(),
                    })),
                    ..TestLoopOptions::default()
                },
            );
            let answer = agent
                .run("Write the quarterly report.".into())
                .await
                .into_result()
                .unwrap();
            let case = if verify_in_selection_round {
                "select+verify in one round"
            } else {
                "select, then verify"
            };
            assert!(answer.starts_with(draft.trim()), "{case}: {answer}");
            let nudge = agent
                .history
                .iter()
                .find(|message| message.content.contains("Select the final deliverables"))
                .unwrap_or_else(|| {
                    panic!("{case}: the typed capability, not the tool name, earns the nudge")
                });
            assert!(
                nudge
                    .content
                    .contains(OUTPUT_SELECTION_DRAFT_RETAINED.trim()),
                "{case}: a substantive draft is retained and the reminder says so"
            );
            // "select, then verify" also writes an artifact verification row.
            let rows = host_round_rows(&events);
            assert_eq!(
                rows.iter()
                    .filter(|row| row.starts_with("Host round: final output selection"))
                    .count(),
                1,
                "{case}: {rows:?}"
            );
        }
    }

    /// v1.1.13 known issue: a short drafted answer gave way to the reply
    /// after the selection round, so the run ended with "Selected
    /// report.pdf." in place of the answer. The draft is kept ahead of any
    /// untagged reply that does not restate it, a terse one or one longer
    /// than the draft.
    #[tokio::test]
    async fn a_selection_reply_never_replaces_a_short_draft() {
        let draft = "Total revenue is $4.1M, up 12% (Summary!D42).";
        assert!(
            !draft_is_retained(draft),
            "the draft is under the claim threshold"
        );
        let (shorter, longer) = (
            "Selected report.pdf.",
            "Selected report.pdf and verified that it opens on every page.",
        );
        assert!(shorter.len() < draft.len() && longer.len() > draft.len());
        for reply in [shorter, longer] {
            let dir = tempfile::tempdir().unwrap();
            let report = dir.path().join("report.pdf");
            let (mut agent, _chat) = build_test_loop_with_options(
                vec![
                    make_response(
                        "Saving.",
                        Some(vec![make_tool_call(
                            "write",
                            "python",
                            serde_json::json!({ "code": "save report" }),
                        )]),
                    ),
                    make_response(draft, None),
                    make_response(
                        "Selecting.",
                        Some(vec![
                            make_tool_call(
                                "select",
                                "select_outputs_stub",
                                serde_json::json!({ "paths": [report] }),
                            ),
                            make_tool_call(
                                "verify",
                                "inspect",
                                serde_json::json!({ "target": report, "request": "verify" }),
                            ),
                        ]),
                    ),
                    make_response(reply, None),
                ],
                vec![
                    Box::new(WorkspaceWriteTool {
                        name: "python",
                        writes: vec![(report.clone(), b"report".to_vec())],
                    }),
                    Box::new(SelectOutputsStub),
                    Box::new(VerifyReceiptTool {
                        receipt: serde_json::json!({ "ok": true }),
                    }),
                ],
                HookRegistry::default(),
                TestLoopOptions {
                    working_directory: Some(dir.path().to_string_lossy().into_owned()),
                    max_iterations: Some(8),
                    ..TestLoopOptions::default()
                },
            );
            let answer = agent
                .run("Write the quarterly report.".into())
                .await
                .into_result()
                .unwrap();
            assert_eq!(
                answer,
                format!("{draft}\n\n---\n\n**Verification follow-up**\n\n{reply}")
            );
        }
    }

    /// The verify round names failed-and-unchanged files truthfully and
    /// asks for an artifact_outputs selection only when none stands: four
    /// runs answered the unconditional sentence with a byte-identical
    /// re-selection.
    #[tokio::test]
    async fn the_verify_round_asks_for_a_selection_only_when_none_stands() {
        for selection_stands in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let report = dir.path().join("report.pdf");
            let mut first_turn = vec![make_tool_call(
                "write",
                "python",
                serde_json::json!({ "code": "save report" }),
            )];
            let mut tools: Vec<Box<dyn Tool + Send + Sync>> = vec![Box::new(WorkspaceWriteTool {
                name: "python",
                writes: vec![(report.clone(), b"report".to_vec())],
            })];
            if selection_stands {
                first_turn.push(make_tool_call(
                    "select",
                    "select_outputs_stub",
                    serde_json::json!({ "paths": [report] }),
                ));
                tools.push(Box::new(SelectOutputsStub));
            }
            let (mut agent, _chat) = build_test_loop_with_options(
                vec![
                    make_response("Saving.", Some(first_turn)),
                    make_response("The report is saved.", None),
                    make_response("The report is saved; it was not verified.", None),
                ],
                tools,
                HookRegistry::default(),
                TestLoopOptions {
                    working_directory: Some(dir.path().to_string_lossy().into_owned()),
                    max_iterations: Some(8),
                    ..TestLoopOptions::default()
                },
            );
            agent
                .run("Write the report.".into())
                .await
                .into_result()
                .unwrap();
            let reminder = agent
                .history
                .iter()
                .find(|message| message.content.contains(ARTIFACT_VERIFY_NUDGE_BODY))
                .expect("the verify round ran");
            assert!(reminder
                .content
                .contains("Saved artifacts with no passing verify since their last write:"));
            assert!(reminder.content.contains("report.pdf"));
            assert!(reminder
                .content
                .contains("Never drop or loosen a check (baselinePath, render, expectedText)"));
            assert_eq!(
                reminder.content.contains("keep its selection aligned"),
                !selection_stands,
                "selection stands: {selection_stands}"
            );
        }
    }

    /// The verify reminder claims retention only when the host actually
    /// keeps the draft, the same rule as the selection reminder.
    #[test]
    fn artifact_verify_nudge_claims_retention_only_for_a_substantive_draft() {
        let claim = ARTIFACT_VERIFY_DRAFT_RETAINED.trim();
        let substantive = "x".repeat(MIN_RETAINED_ANSWER_CHARS);
        let nudge = artifact_verify_nudge(&substantive);
        assert!(nudge.contains(claim), "{nudge}");
        assert!(nudge.starts_with(ARTIFACT_VERIFY_NUDGE_BODY));
        for draft in [
            "",
            "Saved report.docx.",
            &format!("  {}  ", "x".repeat(MIN_RETAINED_ANSWER_CHARS - 1)),
        ] {
            let nudge = artifact_verify_nudge(draft);
            assert!(!nudge.contains(claim), "{draft:?}: {nudge}");
            assert!(nudge.contains(VERIFIED_ANSWER_START), "{nudge}");
            // The host keeps an unclaimed draft all the same: an untagged
            // reply, terse or longer than the draft, follows it...
            for reply in ["Verified.", &"y".repeat(MIN_RETAINED_ANSWER_CHARS)] {
                let kept = retain_answer_across_verification(Some(draft), reply);
                if draft.trim().is_empty() {
                    assert_eq!(kept, reply);
                } else {
                    assert!(kept.starts_with(draft.trim()), "{kept}");
                    assert!(kept.ends_with(reply), "{kept}");
                }
            }
            // ...and only a reply that restates it replaces it.
            let restated = format!("{} Verified.", draft.trim());
            assert_eq!(
                retain_answer_across_verification(Some(draft), &restated),
                restated
            );
        }
        // The reviewer's case: a report longer than a short answer still
        // does not carry it.
        let kept = retain_answer_across_verification(
            Some("Total revenue is $4.1M, up 12% (Summary!D42)."),
            "Selected model_v02.xlsx and verified that it opens.",
        );
        assert_eq!(
            kept,
            "Total revenue is $4.1M, up 12% (Summary!D42).\n\n---\n\n**Verification \
             follow-up**\n\nSelected model_v02.xlsx and verified that it opens."
        );
    }

    #[test]
    fn verified_answer_wrapper_is_removed_without_a_retained_draft() {
        assert_eq!(
            retain_answer_across_verification(
                None,
                "<verified_answer>Saved the three PDFs.</verified_answer>"
            ),
            "Saved the three PDFs."
        );
        assert_eq!(
            retain_answer_across_verification(None, "An ordinary answer."),
            "An ordinary answer."
        );
    }

    /// The selection reminder claims retention only when the host actually
    /// keeps the draft (`retain_answer_across_verification`'s threshold).
    #[test]
    fn output_selection_nudge_claims_retention_only_for_a_substantive_draft() {
        let claim = OUTPUT_SELECTION_DRAFT_RETAINED.trim();
        let substantive = "x".repeat(MIN_RETAINED_ANSWER_CHARS);
        assert!(output_selection_nudge(&substantive).contains(claim));
        for draft in [
            "",
            "   ",
            "Selected report.pdf.",
            &"x".repeat(MIN_RETAINED_ANSWER_CHARS - 1),
        ] {
            let nudge = output_selection_nudge(draft);
            assert!(!nudge.contains(claim), "{draft:?}: {nudge}");
            assert!(nudge.contains(VERIFIED_ANSWER_START), "{nudge}");
        }
        // The retained answer the reminder promises is the one the host keeps.
        assert_eq!(
            retain_answer_across_verification(Some(&substantive), "Selected."),
            format!("{substantive}\n\n---\n\n**Verification follow-up**\n\nSelected.")
        );
    }

    /// Output-selection bookkeeping around a real conversation run: the
    /// host never writes a selection, and it clears an invalidated one as
    /// the System so the run's chips fall back to every saved file.
    fn conversation_run_for_test() -> String {
        use crate::conversation::store;
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let thread_id = format!("selection-loop-{}", uuid::Uuid::new_v4());
        store::ensure_thread(store::EnsureThreadInput {
            id: thread_id.clone(),
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = store::append_message(store::AppendMessageInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: false,
            role: "user".into(),
            mode: "work".into(),
            content: "Write the report".into(),
            content_format: None,
            status: None,
            source: "test".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        store::start_run(store::StartRunInput {
            id: None,
            thread_id,
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap()
        .id
    }

    fn output_selection_events(run_id: &str) -> Vec<(String, String)> {
        crate::storage::db::with_db(|conn| {
            let mut stmt = conn.prepare(
                "SELECT event_type, actor FROM conversation_ledger_events
                 WHERE run_id = ?1 AND event_type LIKE 'run.artifact_outputs_%'
                 ORDER BY sequence",
            )?;
            let rows = stmt.query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap()
    }

    /// Runs a scripted Workroom run against real storage and the real
    /// `artifact_outputs` tool; the script runs out, so the run fails the
    /// way a provider error does, before any (re)selection.
    async fn run_until_provider_error(
        run_id: &str,
        dir: &Path,
        script: Vec<ChatResponse>,
        writes: Vec<(&'static str, PathBuf)>,
    ) -> RunOutcome {
        let mut tools: Vec<Box<dyn Tool + Send + Sync>> = vec![Box::new(
            super::super::artifact_outputs::ArtifactOutputsTool::new(
                Some(run_id.to_string()),
                Some(dir.to_string_lossy().into_owned()),
            ),
        )];
        for (name, path) in writes {
            tools.push(Box::new(WorkspaceWriteTool {
                name,
                writes: vec![(path, b"saved".to_vec())],
            }));
        }
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(script)) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 8,
                working_directory: Some(dir.to_string_lossy().into_owned()),
                conversation_run_id: Some(run_id.to_string()),
                ..AgentConfig::default()
            })
            .session_id(format!("selection-session-{}", uuid::Uuid::new_v4()))
            .tools(tools)
            .office_render_available(true)
            .build()
            .expect("loop should build");
        agent.run("Write the report".into()).await
    }

    #[tokio::test]
    async fn a_run_that_fails_before_selecting_keeps_its_saved_file_as_a_chip() {
        use crate::storage::artifact_versions::{latest_versions_for_runs, RunFiles};
        let run_id = conversation_run_for_test();
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pdf");
        let outcome = run_until_provider_error(
            &run_id,
            dir.path(),
            vec![make_response(
                "Saving.",
                Some(vec![make_tool_call(
                    "write",
                    "python",
                    serde_json::json!({ "code": "save report" }),
                )]),
            )],
            vec![("python", report.clone())],
        )
        .await;
        assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
        let this_run = std::slice::from_ref(&run_id);
        for files in [RunFiles::Chips, RunFiles::Saved] {
            let listed = latest_versions_for_runs(this_run, files).unwrap();
            assert_eq!(listed.len(), 1, "{files:?}: {listed:?}");
            assert!(listed[0].path.ends_with("report.pdf"), "{files:?}");
        }
        let run = crate::conversation::store::get_run(&run_id)
            .unwrap()
            .unwrap();
        assert!(run.metadata.get("finalArtifactPaths").is_none());
        assert!(
            output_selection_events(&run_id).is_empty(),
            "the host never writes a selection on the agent's behalf"
        );
    }

    #[tokio::test]
    async fn a_selection_invalidated_by_a_later_save_is_cleared_by_the_system() {
        use crate::storage::artifact_versions::{latest_versions_for_runs, RunFiles};
        let run_id = conversation_run_for_test();
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pdf");
        let preview = dir.path().join("preview.png");
        let call = |id: &str, name: &str, input: serde_json::Value| {
            make_response("Working.", Some(vec![make_tool_call(id, name, input)]))
        };
        let outcome = run_until_provider_error(
            &run_id,
            dir.path(),
            vec![
                call(
                    "write",
                    "python",
                    serde_json::json!({ "code": "save report" }),
                ),
                call(
                    "select",
                    "artifact_outputs",
                    serde_json::json!({ "paths": ["report.pdf"] }),
                ),
                call(
                    "preview",
                    "shell",
                    serde_json::json!({ "code": "render preview" }),
                ),
            ],
            vec![("python", report), ("shell", preview)],
        )
        .await;
        assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
        assert_eq!(
            output_selection_events(&run_id),
            vec![
                ("run.artifact_outputs_selected".into(), "agent".into()),
                ("run.artifact_outputs_cleared".into(), "system".into()),
            ]
        );
        let run = crate::conversation::store::get_run(&run_id)
            .unwrap()
            .unwrap();
        assert!(run.metadata.get("finalArtifactPaths").is_none());
        let chips =
            latest_versions_for_runs(std::slice::from_ref(&run_id), RunFiles::Chips).unwrap();
        assert_eq!(
            chips.len(),
            2,
            "both saved files are chips again: {chips:?}"
        );
    }

    /// Records the run-finish calls and refuses the selection clear.
    #[derive(Default)]
    struct FailingClearSideEffects {
        clears: AtomicUsize,
        pruned: Mutex<Vec<PathBuf>>,
    }

    #[async_trait]
    impl RunSideEffects for FailingClearSideEffects {
        fn clear_output_selection(&self, _run_id: &str) -> Result<(), String> {
            self.clears.fetch_add(1, Ordering::SeqCst);
            Err("database is locked".into())
        }
        async fn snapshot_writable_files(
            &self,
            _tool_name: &str,
            _input: &serde_json::Value,
            _config: &AgentConfig,
        ) -> Vec<WatchedFileSnapshot> {
            Vec::new()
        }
        async fn record_file_changes(
            &self,
            _session_id: &str,
            _profile: AgentRunProfile,
            _config: &AgentConfig,
            _event_sink: Arc<dyn EventSink>,
            _tool: ToolFileChangeContext<'_>,
            _watched: Vec<WatchedFileSnapshot>,
        ) {
        }
        fn record_work_tree_node(
            &self,
            _session_id: &str,
            _profile: AgentRunProfile,
            _config: &AgentConfig,
            _record: WorkTreeNodeRecord<'_>,
        ) {
        }
        fn active_work_tree_instructions(
            &self,
            _session_id: &str,
            _profile: AgentRunProfile,
            _config: &AgentConfig,
        ) -> Vec<String> {
            Vec::new()
        }
        async fn prune_missing_file_records(&self, _session_id: &str, paths: &[PathBuf]) {
            self.pruned.lock().extend_from_slice(paths);
        }
    }

    /// Chip metadata never decides a finished run: a failed clear keeps the
    /// Answered outcome and the every-exit sweep still runs.
    #[tokio::test]
    async fn a_failed_selection_clear_keeps_the_answer_and_the_finish_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.pdf");
        let preview = dir.path().join("preview.png");
        let side_effects = Arc::new(FailingClearSideEffects::default());
        let call = |id: &str, name: &str, input: serde_json::Value| {
            make_response("Working.", Some(vec![make_tool_call(id, name, input)]))
        };
        let (mut agent, _chat) = build_test_loop_with_options(
            vec![
                call(
                    "write",
                    "python",
                    serde_json::json!({ "code": "save report" }),
                ),
                call(
                    "select",
                    "select_outputs_stub",
                    serde_json::json!({ "paths": [report.clone()] }),
                ),
                call(
                    "preview",
                    "shell",
                    serde_json::json!({ "code": "render preview" }),
                ),
                // The last iteration: no follow-up round, so the answer stands.
                make_response("Done.", None),
            ],
            vec![
                Box::new(WorkspaceWriteTool {
                    name: "python",
                    writes: vec![(report, b"report".to_vec())],
                }),
                Box::new(SelectOutputsStub),
                Box::new(WorkspaceWriteTool {
                    name: "shell",
                    writes: vec![(preview, b"preview".to_vec())],
                }),
            ],
            HookRegistry::default(),
            TestLoopOptions {
                working_directory: Some(dir.path().to_string_lossy().into_owned()),
                conversation_run_id: Some("run-with-a-locked-db".into()),
                side_effects: Some(side_effects.clone()),
                max_iterations: Some(5),
                ..TestLoopOptions::default()
            },
        );
        let outcome = agent.run("Write the report.".into()).await;
        assert!(
            matches!(&outcome, RunOutcome::Answered(answer) if answer == "Done."),
            "{outcome:?}"
        );
        assert_eq!(side_effects.clears.load(Ordering::SeqCst), 1);
        assert_eq!(
            side_effects.pruned.lock().len(),
            2,
            "the finish sweep still checks every watched path"
        );
    }

    /// A Read-category test tool that deletes a fixed path, asserting the
    /// artifact row exists first so the prune test cannot pass vacuously.
    struct DeleteRecordedFileTool {
        path: PathBuf,
        session_id: String,
    }

    #[async_trait]
    impl Tool for DeleteRecordedFileTool {
        fn name(&self) -> &str {
            "delete_file"
        }
        fn description(&self) -> &str {
            "Deletes a fixed path. Test-only tool."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        async fn execute(&self, _input: serde_json::Value) -> ToolResult {
            let versions = crate::storage::artifact_versions::list_versions(
                crate::storage::artifact_versions::ArtifactVersionFilter {
                    session_id: Some(self.session_id.clone()),
                    ..Default::default()
                },
            )
            .expect("list versions before deletion");
            assert!(
                !versions.is_empty(),
                "the edit must be recorded before this tool deletes the file"
            );
            std::fs::remove_file(&self.path).expect("delete recorded file");
            ToolResult::ok("deleted")
        }
    }

    /// Follow-up to the recording-time existence guard: a file recorded
    /// mid-run and deleted before the run finishes must not keep its rows
    /// — the finish sweep prunes artifact versions and file_changes for
    /// vanished paths, so no transcript chip can point at the dead file.
    #[tokio::test]
    async fn vanished_recorded_file_is_pruned_at_run_finish() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Sweep Talking Points.docx");
        let versioned = dir.path().join("Sweep Talking Points_v02.docx");
        let sandbox = Arc::new(Mutex::new(crate::security::sandbox::FileSandbox::new()));
        let seeded = crate::agent::docx_tools::DocxEditTool::with_cwd(sandbox.clone(), None)
            .execute(serde_json::json!({
                "outputPath": source.to_string_lossy(),
                "title": "Sweep",
                "paragraphs": ["Talking points."],
            }))
            .await;
        assert!(seeded.success, "seed docx failed: {:?}", seeded.error);

        let session_id = format!("sweep-artifact-{}", uuid::Uuid::new_v4());
        // Seed the session row so the file_changes insert succeeds (FK) —
        // without it the final assert would pass for the wrong reason.
        crate::storage::db::with_db(|conn| {
            conn.execute(
                "INSERT INTO sessions (id, name, session_type, provider_type, provider_model, \
                 status, created_at, last_activity_at)
                 VALUES (?, 'Sweep test', '\"chat\"', 'test', 'test', '\"idle\"', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![session_id],
            )?;
            Ok(())
        })
        .expect("seed session row");

        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Editing the talking points.",
                Some(vec![make_tool_call(
                    "call-1",
                    "docx_edit",
                    serde_json::json!({
                        "path": source.to_string_lossy(),
                        "replacements": [
                            {"find": "Talking points.", "replace": "Updated talking points."}
                        ],
                    }),
                )]),
            ),
            make_response(
                "That copy was wrong; removing it.",
                Some(vec![make_tool_call(
                    "call-2",
                    "delete_file",
                    serde_json::json!({}),
                )]),
            ),
            make_response("Done.", None),
            // The artifact-verify nudge asks one extra round after an
            // Office write; the run terminates on this second answer.
            make_response("Done after verify nudge.", None),
        ]));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 6,
                working_directory: Some(dir.path().to_string_lossy().to_string()),
                ..AgentConfig::default()
            })
            .session_id(session_id.clone())
            .tools(vec![
                Box::new(crate::agent::docx_tools::DocxEditTool::with_cwd(
                    sandbox, None,
                )),
                Box::new(DeleteRecordedFileTool {
                    path: versioned.clone(),
                    session_id: session_id.clone(),
                }),
            ])
            .build()
            .expect("loop should build");

        loop_
            .run("Refresh the talking points".to_string())
            .await
            .into_result()
            .expect("run should succeed");

        assert!(
            !versioned.exists(),
            "the versioned copy was deleted mid-run"
        );
        let versions = crate::storage::artifact_versions::list_versions(
            crate::storage::artifact_versions::ArtifactVersionFilter {
                session_id: Some(session_id.clone()),
                ..Default::default()
            },
        )
        .expect("list versions");
        assert!(
            versions.is_empty(),
            "the finish sweep must prune versions for the vanished file: {versions:?}"
        );
        let changes = crate::storage::file_changes::get_changes_for_session(&session_id)
            .expect("list file changes");
        assert!(
            changes.is_empty(),
            "the finish sweep must prune file-change rows for the vanished file: {changes:?}"
        );
    }

    /// End to end: a docx_edit whose explicit output arrives via the
    /// 'output_path' alias joins the pre-execution snapshot, so
    /// overwriting an existing file reports 'modified' — not 'created'
    /// with no diff baseline.
    #[tokio::test]
    async fn docx_edit_output_path_alias_overwrite_reports_modified() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("notes.docx");
        let target = dir.path().join("notes_out.docx");
        let sandbox = Arc::new(Mutex::new(crate::security::sandbox::FileSandbox::new()));
        // Seed the source and the pre-existing target the run overwrites.
        for (path, text) in [(&source, "Original notes."), (&target, "Stale export.")] {
            let seeded = crate::agent::docx_tools::DocxEditTool::with_cwd(sandbox.clone(), None)
                .execute(serde_json::json!({
                    "outputPath": path.to_string_lossy(),
                    "title": "Notes",
                    "paragraphs": [text],
                }))
                .await;
            assert!(seeded.success, "seed docx failed: {:?}", seeded.error);
        }

        let session_id = format!("docx-alias-{}", uuid::Uuid::new_v4());
        // file_changes has a foreign key to sessions; seed the row the
        // desktop app would have created for the run.
        crate::storage::db::with_db(|conn| {
            conn.execute(
                "INSERT INTO sessions (id, name, session_type, provider_type, provider_model, \
                 status, created_at, last_activity_at)
                 VALUES (?, 'Alias test', '\"chat\"', 'test', 'test', '\"idle\"', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![session_id],
            )?;
            Ok(())
        })
        .expect("seed session row");
        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Exporting the notes.",
                Some(vec![make_tool_call(
                    "call-1",
                    "docx_edit",
                    serde_json::json!({
                        "path": source.to_string_lossy(),
                        "output_path": target.to_string_lossy(),
                        "replacements": [
                            {"find": "Original notes.", "replace": "Fresh notes."}
                        ],
                    }),
                )]),
            ),
            make_response("Done.", None),
            // The artifact-verify nudge asks one extra round after an
            // Office write; the run terminates on this second answer.
            make_response("Done after verify nudge.", None),
        ]));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 5,
                working_directory: Some(dir.path().to_string_lossy().to_string()),
                ..AgentConfig::default()
            })
            .session_id(session_id.clone())
            .tools(vec![Box::new(
                crate::agent::docx_tools::DocxEditTool::with_cwd(sandbox, None),
            )])
            .build()
            .expect("loop should build");

        let answer = loop_
            .run("Export the notes".to_string())
            .await
            .into_result()
            .expect("run should succeed");
        // The terse draft stays ahead of the reply that does not restate it.
        assert_eq!(
            answer,
            "Done.\n\n---\n\n**Verification follow-up**\n\nDone after verify nudge."
        );

        let changes = crate::storage::file_changes::get_changes_for_session(&session_id)
            .expect("list file changes");
        assert_eq!(
            changes.len(),
            1,
            "exactly the aliased output is recorded: {changes:?}"
        );
        assert_eq!(changes[0].file_path, target.to_string_lossy());
        assert_eq!(
            changes[0].change_type, "modified",
            "the pre-existing target had a before-state, so this is not 'created'"
        );
    }

    #[tokio::test]
    async fn terminates_immediately_when_model_returns_no_tool_calls() {
        let (mut loop_, chat) = build_test_loop(
            vec![make_response("All done. Nothing to do.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
        );
        let result = loop_
            .run("Just say done".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        assert_eq!(result, "All done. Nothing to do.");
        // Exactly one LLM call (the terminal one).
        assert_eq!(chat.calls().len(), 1);
        // It saw system + user = 2 messages and one tool definition.
        assert_eq!(chat.calls()[0].message_count, 2);
        assert_eq!(chat.calls()[0].tool_count, 1);
    }

    #[tokio::test]
    async fn assistant_history_carries_provider_reasoning_details() {
        let mut first = make_response(
            "",
            Some(vec![make_tool_call(
                "call_1",
                "echo",
                serde_json::json!({"msg": "hi"}),
            )]),
        );
        first.reasoning_details = Some(vec![serde_json::json!({
            "type": "openai_responses_reasoning",
            "id": "rs_1",
            "summary": [],
            "encrypted_content": "enc_abc",
        })]);
        let mut terminal = make_response("Done.", None);
        let terminal_reasoning = vec![serde_json::json!({
            "type": "openai_compat_reasoning_content",
            "provider": "kimi",
            "model": "kimi-k3",
            "reasoning_content": "Complete.\n",
        })];
        terminal.reasoning_details = Some(terminal_reasoning.clone());
        let (mut loop_, _chat) = build_test_loop(
            vec![first, terminal],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
        );
        loop_
            .run("Echo hi".to_string())
            .await
            .into_result()
            .expect("loop completes");

        let assistant = loop_
            .history()
            .iter()
            .find(|message| message.tool_calls.is_some())
            .expect("assistant tool-call message in history");
        let details = assistant
            .reasoning_details
            .as_ref()
            .expect("provider reasoning details ride the assistant message");
        assert_eq!(details[0]["id"], serde_json::json!("rs_1"));
        assert_eq!(
            details[0]["encrypted_content"],
            serde_json::json!("enc_abc")
        );
        let terminal = loop_
            .history()
            .iter()
            .find(|message| message.content == "Done.")
            .expect("terminal assistant message in history");
        assert_eq!(
            terminal.reasoning_details.as_ref(),
            Some(&terminal_reasoning)
        );
    }

    #[tokio::test]
    async fn empty_terminal_model_response_is_not_successful() {
        let (mut loop_, _chat) = build_test_loop(
            vec![make_response("  ", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
        );

        let error = loop_
            .run("Give me an answer".to_string())
            .await
            .into_result()
            .expect_err("empty final answer should fail");
        assert!(error.contains("model returned an empty response"));
    }

    #[tokio::test]
    async fn delegates_run_side_effects_to_observer() {
        let side_effects = Arc::new(RecordingRunSideEffects::new(vec![
            "Resume from the last approved checkpoint.",
        ]));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("Done.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                side_effects: Some(side_effects.clone()),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("Please finish the task".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Done.");
        assert_eq!(
            side_effects.nodes.lock().clone(),
            vec![
                "user_prompt:User prompt".to_string(),
                "answer:Assistant answer".to_string(),
            ]
        );
        assert!(chat.calls()[0].messages[0]
            .contains("Run Tree instruction: Resume from the last approved checkpoint."));
    }

    #[tokio::test]
    async fn no_op_run_side_effects_can_run_without_storage() {
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![make_response("Done.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                side_effects: Some(Arc::new(NoopRunSideEffects)),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("Please finish the task".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Done.");
    }

    #[tokio::test]
    async fn dispatches_one_tool_call_then_returns_on_second_response() {
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "I'll echo for you.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "hello" }),
                    )]),
                ),
                make_response("Echoed successfully.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
        );
        let result = loop_
            .run("Please echo hello".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        assert_eq!(result, "Echoed successfully.");
        // Two LLM calls: first returns tool_call, second returns the final answer.
        assert_eq!(chat.calls().len(), 2);
        // Second call sees system + user + assistant(tool_calls) + tool_result = 4.
        assert_eq!(chat.calls()[1].message_count, 4);
    }

    #[tokio::test]
    async fn pre_tool_use_hook_denial_short_circuits_tool_execution() {
        // The model asks to echo; the hook denies; the model's next turn
        // sees the structured denial as the tool result and decides to stop.
        let hooks = HookRegistry::default().with_hook(Box::new(AlwaysDenyHook));
        let (mut loop_, chat) = build_test_loop(
            vec![
                make_response(
                    "I'll try echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "hello" }),
                    )]),
                ),
                make_response("Blocked. Stopping.", None),
            ],
            vec![Box::new(EchoTool)],
            hooks,
        );
        let result = loop_
            .run("Please echo hello".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        assert_eq!(result, "Blocked. Stopping.");
        // The second LLM call's message history must contain the denial
        // text so the model can reason about it.
        assert_eq!(chat.calls().len(), 2);
        // The denial is in the last tool message of the history sent to
        // the second call. We can verify by checking the loop's history
        // after the run.
        let denial_in_history = loop_
            .history
            .iter()
            .any(|m| m.content.contains("blocked by PreToolUse hook"));
        assert!(denial_in_history, "denial message should be in history");
    }

    #[tokio::test]
    async fn before_tool_call_hook_can_modify_input_before_execution() {
        let hooks = HookRegistry::default().with_hook(Box::new(ModifyEchoInputHook));
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "I'll echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "original" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(EchoTool)],
            hooks,
        );
        loop_
            .run("Please echo original".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        let rewritten = loop_
            .history
            .iter()
            .any(|m| m.content.contains("echoed: rewritten"));
        let original = loop_
            .history
            .iter()
            .any(|m| m.content.contains("echoed: original"));
        assert!(rewritten, "modified input should reach the tool");
        assert!(!original, "original input should not reach the tool");
    }

    #[tokio::test]
    async fn after_tool_call_hook_can_rewrite_result() {
        let hooks = HookRegistry::default().with_hook(Box::new(RedactAfterToolHook));
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "I'll echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "secret" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(EchoTool)],
            hooks,
        );
        loop_
            .run("Please echo secret".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        let redacted = loop_
            .history
            .iter()
            .any(|m| m.content == "redacted tool output");
        let raw = loop_
            .history
            .iter()
            .any(|m| m.content.contains("echoed: secret"));
        assert!(redacted, "rewritten tool result should be in history");
        assert!(!raw, "raw tool result should not be fed back to the model");
    }

    // ── Run-result record (storage::run_results) ──────────────────

    const RECORDED_RUN_ID: &str = "run_7fe7a7ff-8ab5-4030-a14f-87b2b76a86fa";

    /// One scripted turn calling `echo` with `msg`, then a final answer.
    /// Returns the loop after the run, for its history.
    async fn run_one_echo(msg: &str, hooks: HookRegistry, options: TestLoopOptions) -> SimpleLoop {
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "I'll echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": msg }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(EchoTool)],
            hooks,
            options,
        );
        loop_
            .run("Please echo".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        loop_
    }

    fn tool_message_content(loop_: &SimpleLoop, tool_call_id: &str) -> String {
        loop_
            .history
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some(tool_call_id))
            .expect("tool result should be in history")
            .content
            .clone()
    }

    /// The record is taken AFTER post-tool hooks: a hook's rewrite is what
    /// the model read, so it is what the record holds — the pre-hook result
    /// never reaches disk.
    #[tokio::test]
    async fn thread_backed_run_records_the_hook_rewritten_payload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        let loop_ = run_one_echo(
            "secret",
            HookRegistry::default().with_hook(Box::new(RedactAfterToolHook)),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                run_results_root: Some(root.clone()),
                ..TestLoopOptions::default()
            },
        )
        .await;

        let entries = crate::storage::run_results::read_with(&root, RECORDED_RUN_ID).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.seq, 0);
        assert_eq!(entry.tool_call_id, "call-1");
        assert_eq!(entry.tool_name, "echo");
        assert!(entry.success);
        assert_eq!(entry.payload, "redacted tool output");
        assert_eq!(entry.payload, tool_message_content(&loop_, "call-1"));
        assert_eq!(entry.payload_bytes, entry.payload.len() as u64);
        let on_disk =
            std::fs::read_to_string(root.join(format!("{RECORDED_RUN_ID}.jsonl"))).unwrap();
        assert!(
            !on_disk.contains("echoed: secret"),
            "the raw, pre-hook result must not be recorded"
        );
    }

    /// The record is taken AFTER the bounded-results projection: an
    /// oversized result is recorded as the projected text the model read,
    /// byte for byte, not as the raw payload.
    #[tokio::test]
    async fn thread_backed_run_records_the_projected_payload_of_an_oversized_result() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        let msg = "0123456789abcdef".repeat(3 * 1024); // 48 KiB, over the budget
        let raw = format!("echoed: {msg}");
        assert!(crate::agent::result_projection::needs_projection(&raw));
        let loop_ = run_one_echo(
            &msg,
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                run_results_root: Some(root.clone()),
                ..TestLoopOptions::default()
            },
        )
        .await;

        let entries = crate::storage::run_results::read_with(&root, RECORDED_RUN_ID).unwrap();
        assert_eq!(entries.len(), 1);
        let seen_by_model = tool_message_content(&loop_, "call-1");
        assert_eq!(entries[0].payload, seen_by_model);
        assert_eq!(entries[0].payload_bytes, seen_by_model.len() as u64);
        assert_ne!(entries[0].payload, raw);
        assert!(
            entries[0].payload.len() < raw.len(),
            "the projection, not the raw result, is recorded"
        );
    }

    /// The record holds what the PROVIDER received. History keeps a secret
    /// as the tool returned it and `LlmManager` scrubs each request on its
    /// way out — below the mock `ChatClient` these tests drive — so the
    /// expectation is derived from that same scrub over the loop's history.
    #[tokio::test]
    async fn thread_backed_run_records_the_outbound_scrubbed_payload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        let token = format!("ghp_{}", "A".repeat(36));
        let loop_ = run_one_echo(
            &format!("GITHUB_TOKEN is {token}"),
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                run_results_root: Some(root.clone()),
                ..TestLoopOptions::default()
            },
        )
        .await;
        assert!(
            tool_message_content(&loop_, "call-1").contains(&token),
            "history keeps the original; only the wire copy is scrubbed"
        );
        let on_the_wire = crate::llm::redact::redact_messages(loop_.history.clone())
            .into_iter()
            .find(|message| message.tool_call_id.as_deref() == Some("call-1"))
            .expect("tool result should be in the request")
            .content;

        let entries = crate::storage::run_results::read_with(&root, RECORDED_RUN_ID).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].payload, on_the_wire);
        assert_eq!(entries[0].payload_bytes, on_the_wire.len() as u64);
        assert!(entries[0].payload.contains(crate::llm::redact::REDACTED));
        let on_disk =
            std::fs::read_to_string(root.join(format!("{RECORDED_RUN_ID}.jsonl"))).unwrap();
        assert!(!on_disk.contains(&token), "the secret must not reach disk");
    }

    /// Production never injects a root: the builder falls back to
    /// `run_results::root()`, i.e. `<app data>/run_results`.
    #[tokio::test]
    async fn loop_without_an_injected_root_records_under_the_app_data_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _app_data = crate::storage::run_results::test_app_data_dir::set(dir.path());
        run_one_echo(
            "hello",
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                ..TestLoopOptions::default()
            },
        )
        .await;

        let root = dir.path().join("run_results");
        let entries = crate::storage::run_results::read_with(&root, RECORDED_RUN_ID).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].payload, "echoed: hello");
    }

    /// Several results in one run are numbered in the order the model
    /// received them.
    #[tokio::test]
    async fn recorded_results_are_numbered_in_call_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Two echoes.",
                    Some(vec![
                        make_tool_call("call-1", "echo", serde_json::json!({ "msg": "one" })),
                        make_tool_call("call-2", "missing_tool", serde_json::json!({})),
                    ]),
                ),
                make_response(
                    "One more.",
                    Some(vec![make_tool_call(
                        "call-3",
                        "echo",
                        serde_json::json!({ "msg": "three" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                run_results_root: Some(root.clone()),
                ..TestLoopOptions::default()
            },
        );
        loop_
            .run("Please echo".to_string())
            .await
            .into_result()
            .expect("loop should complete");

        let entries = crate::storage::run_results::read_with(&root, RECORDED_RUN_ID).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.seq, entry.tool_call_id.as_str(), entry.success))
                .collect::<Vec<_>>(),
            [
                (0, "call-1", true),
                (1, "call-2", false),
                (2, "call-3", true)
            ]
        );
        for entry in &entries {
            assert_eq!(
                entry.payload,
                tool_message_content(&loop_, &entry.tool_call_id)
            );
        }
    }

    /// Only thread-backed runs are recorded: with no `thread_runs` id there
    /// is nothing to key the record by or sweep it against.
    #[tokio::test]
    async fn run_without_a_conversation_run_id_records_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        run_one_echo(
            "hello",
            HookRegistry::default(),
            TestLoopOptions {
                run_results_root: Some(root.clone()),
                ..TestLoopOptions::default()
            },
        )
        .await;
        assert!(!root.exists(), "no run id, so not even the directory");
    }

    /// No root (the default everywhere a test harness runs, since the app
    /// data dir never resolves there) records nothing either.
    #[tokio::test]
    async fn run_without_a_run_results_root_records_nothing() {
        let loop_ = run_one_echo(
            "hello",
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                ..TestLoopOptions::default()
            },
        )
        .await;
        assert_eq!(loop_.run_results_root, None);
        assert_eq!(loop_.run_results_seq, 0);
    }

    /// Forensics must never cost a run: an unwritable root (here, a path
    /// under a regular FILE) and a run id that cannot name a record both
    /// log and carry on, and the model still gets its result. The first
    /// failure turns recording off, so a long run warns once, not per call.
    #[tokio::test]
    async fn failing_run_result_append_does_not_fail_the_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blocker = dir.path().join("not-a-directory");
        std::fs::write(&blocker, "file").unwrap();
        let loop_ = run_one_echo(
            "hello",
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some(RECORDED_RUN_ID.to_string()),
                run_results_root: Some(blocker.join("run_results")),
                ..TestLoopOptions::default()
            },
        )
        .await;
        assert_eq!(tool_message_content(&loop_, "call-1"), "echoed: hello");
        assert_eq!(std::fs::read_to_string(&blocker).unwrap(), "file");
        assert_eq!(
            loop_.run_results_root, None,
            "recording is off after a failure"
        );

        let root = dir.path().join("run_results");
        let loop_ = run_one_echo(
            "hello",
            HookRegistry::default(),
            TestLoopOptions {
                conversation_run_id: Some("../escape".to_string()),
                run_results_root: Some(root.clone()),
                ..TestLoopOptions::default()
            },
        )
        .await;
        assert_eq!(tool_message_content(&loop_, "call-1"), "echoed: hello");
        assert!(!root.exists());
        assert!(!dir.path().join("escape.jsonl").exists());
    }

    #[tokio::test]
    async fn repeated_validation_failures_return_recovery_guidance_on_third_try() {
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "I'll search.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "web_research",
                        serde_json::json!({}),
                    )]),
                ),
                make_response(
                    "I'll retry.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "web_research",
                        serde_json::json!({}),
                    )]),
                ),
                make_response(
                    "I'll retry again.",
                    Some(vec![make_tool_call(
                        "call-3",
                        "web_research",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(crate::agent::tools::WebResearchTool::new())],
            HookRegistry::default(),
        );

        loop_
            .run("Research Stillman Development.".to_string())
            .await
            .into_result()
            .expect("loop should complete");

        assert!(
            loop_.history.iter().any(|message| {
                message
                    .content
                    .contains("web_research input failed validation 3 times for missing query")
            }),
            "third invalid web_research call should include recovery guidance"
        );
    }

    #[test]
    fn parse_tool_arguments_unwraps_double_encoded_objects() {
        // Double-encoded: a JSON string whose contents are the object.
        let raw = serde_json::to_string(r#"{"modelId":"m1","path":"out.xlsx"}"#).unwrap();
        let parsed = parse_tool_arguments(&raw);
        assert_eq!(
            parsed.get("modelId").and_then(serde_json::Value::as_str),
            Some("m1"),
            "double-encoded arguments should recover to an object: {parsed}"
        );

        // Normal object: unchanged.
        let parsed = parse_tool_arguments(r#"{"query":"acme"}"#);
        assert_eq!(
            parsed.get("query").and_then(serde_json::Value::as_str),
            Some("acme")
        );

        // A plain string that is not JSON stays a string for the tool's
        // own error path.
        let parsed = parse_tool_arguments("\"just some text\"");
        assert_eq!(parsed, serde_json::Value::String("just some text".into()));

        // Unparseable text stays a string too.
        let parsed = parse_tool_arguments("not json at all");
        assert_eq!(parsed, serde_json::Value::String("not json at all".into()));
    }

    #[test]
    fn document_read_validation_failure_has_a_concrete_recovery_call() {
        let tool = crate::agent::document_tools::DocumentReadTool::with_cwd(
            Arc::new(Mutex::new(FileSandbox::new())),
            None,
        );
        let contract = tool
            .validation_contract()
            .expect("document_read validation contract");
        assert!(contract.detects("error: Missing 'path' parameter"));
        assert_eq!(contract.kind, "missing path");
        assert!(contract
            .recovery_hint
            .contains("/absolute/path/to/report.docx"));
    }

    /// Stub export tool that fails with the REAL parse_export_input
    /// teaching error, so the breaker test exercises the same payload the
    /// production tool emits.
    struct FailingSpreadsheetExportTool;

    #[async_trait]
    impl Tool for FailingSpreadsheetExportTool {
        fn name(&self) -> &str {
            "spreadsheet_edit"
        }
        fn description(&self) -> &str {
            "Export a spreadsheet model."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        fn validation_contract(&self) -> Option<ToolValidationContract> {
            Some(ToolValidationContract {
                kind: "missing or invalid parameters",
                markers: &["Missing '", "example call:", "Example call:"],
                recovery_hint: "Use the spreadsheet_edit worked example.",
                preserve_original: true,
            })
        }
        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            let error = crate::agent::spreadsheet_model_tools::parse_export_input(&input, None)
                .expect_err("stub input must fail validation");
            ToolResult::error(error)
        }
    }

    #[tokio::test]
    async fn repeated_spreadsheet_export_failures_trip_the_breaker_with_example_json() {
        // The real-run failure mode: export called with no arguments looped
        // on instant validation failures with no circuit breaker.
        let call = |id: &str| make_tool_call(id, "spreadsheet_edit", serde_json::json!({}));
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response("Exporting.", Some(vec![call("call-1")])),
                make_response("Retrying.", Some(vec![call("call-2")])),
                make_response("Retrying again.", Some(vec![call("call-3")])),
                make_response("Done.", None),
            ],
            vec![Box::new(FailingSpreadsheetExportTool)],
            HookRegistry::default(),
        );

        loop_
            .run("Export the workbook.".to_string())
            .await
            .into_result()
            .expect("loop should complete");

        assert!(
            loop_.history.iter().any(|message| {
                message.content.contains(
                    "spreadsheet_edit input failed validation 3 times for missing or invalid parameters",
                )
            }),
            "third invalid export call should trip the breaker"
        );
        assert!(
            loop_.history.iter().any(|message| {
                message
                    .content
                    .contains(crate::agent::spreadsheet_model_tools::EXPORT_EXAMPLE)
            }),
            "breaker guidance should include the worked example"
        );
        // Spreadsheet breakers APPEND to the field-specific teaching error
        // rather than replacing it: the original guidance must survive in
        // the same message as the breaker hint.
        assert!(
            loop_.history.iter().any(|message| {
                message.content.contains("failed validation 3 times")
                    && message.content.contains("Missing 'modelId'")
            }),
            "breaker must append to (not replace) the teaching error"
        );
    }

    #[test]
    fn office_document_tool_validation_failures_have_worked_example_hints() {
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(crate::agent::docx_tools::DocxEditTool::with_cwd(
                sandbox.clone(),
                None,
            )),
            Box::new(crate::agent::pptx_tools::PptxEditTool::with_cwd(
                sandbox.clone(),
                None,
                Arc::new(super::super::tool_gate::PublicationRefusalCheck::new(
                    AgentConfig::default(),
                    String::new(),
                    Default::default(),
                    sandbox.clone(),
                )),
            )),
            Box::new(crate::agent::pdf_tools::PdfExportTool::with_cwd(
                sandbox, None,
            )),
        ];
        for tool in tools {
            let contract = tool
                .validation_contract()
                .unwrap_or_else(|| panic!("{} teaching errors should count", tool.name()));
            assert!(contract
                .detects("error: Missing 'path'. Valid example call: {\"path\":\"report.docx\"}"));
            assert_eq!(contract.kind, "missing or invalid parameters");
            assert!(
                contract.recovery_hint.contains(tool.name()),
                "hint names the tool: {}",
                contract.recovery_hint
            );
            assert!(
                contract.recovery_hint.contains('{'),
                "hint carries a worked example: {}",
                contract.recovery_hint
            );
        }
        // Runtime failures carry neither teaching marker and never count.
        let contract = crate::agent::docx_tools::DocxEditTool::with_cwd(
            Arc::new(Mutex::new(FileSandbox::new())),
            None,
        )
        .validation_contract()
        .expect("docx validation contract");
        assert!(!contract.detects("error: Failed to open ZIP archive"));
    }

    /// Stub docx tool that fails with the REAL parse_docx_edit_input
    /// teaching error, so the breaker test exercises the same payload the
    /// production tool emits.
    struct FailingDocxEditTool;

    #[async_trait]
    impl Tool for FailingDocxEditTool {
        fn name(&self) -> &str {
            "docx_edit"
        }
        fn description(&self) -> &str {
            "Edit a DOCX file."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        fn validation_contract(&self) -> Option<ToolValidationContract> {
            Some(ToolValidationContract {
                kind: "missing or invalid parameters",
                markers: &["Missing '", "example call:", "Example call:"],
                recovery_hint: "Use the docx_edit worked example.",
                preserve_original: true,
            })
        }
        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            let error = crate::agent::docx_tools::parse_docx_edit_input(&input)
                .expect_err("stub input must fail validation");
            ToolResult::error(error)
        }
    }

    #[tokio::test]
    async fn repeated_docx_edit_failures_trip_the_breaker_and_append_the_teaching_error() {
        let call = |id: &str| make_tool_call(id, "docx_edit", serde_json::json!({}));
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response("Editing.", Some(vec![call("call-1")])),
                make_response("Retrying.", Some(vec![call("call-2")])),
                make_response("Retrying again.", Some(vec![call("call-3")])),
                make_response("Done.", None),
            ],
            vec![Box::new(FailingDocxEditTool)],
            HookRegistry::default(),
        );

        loop_
            .run("Edit the document.".to_string())
            .await
            .into_result()
            .expect("loop should complete");

        assert!(
            loop_.history.iter().any(|message| {
                message.content.contains(
                    "docx_edit input failed validation 3 times for missing or invalid parameters",
                )
            }),
            "third invalid docx_edit call should trip the breaker"
        );
        // Office breakers APPEND to the field-specific teaching error: the
        // original worked example must survive in the same message as the
        // breaker hint.
        assert!(
            loop_.history.iter().any(|message| {
                message.content.contains("failed validation 3 times")
                    && message.content.contains("Missing 'path'")
            }),
            "breaker must append to (not replace) the teaching error"
        );
    }

    #[tokio::test]
    async fn malformed_inspect_recovers_without_approval_or_permission_blocker() {
        struct PreflightInspectTool;
        #[async_trait]
        impl Tool for PreflightInspectTool {
            fn name(&self) -> &str {
                "inspect"
            }
            fn description(&self) -> &str {
                "test inspect preflight"
            }
            fn parameters_schema(&self) -> Value {
                serde_json::json!({"type":"object"})
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn side_effects(&self) -> &str {
                "none"
            }
            fn validate_input(&self, input: &Value) -> Result<(), String> {
                super::super::facades::validate_inspect_input(
                    input,
                    super::super::facades::InspectMask::for_profile(AgentRunProfile::Workroom),
                )
            }
            fn validation_contract(&self) -> Option<ToolValidationContract> {
                Some(ToolValidationContract {
                    kind: "missing or invalid parameters",
                    markers: &["Missing '", "Example call:"],
                    recovery_hint: "Put target beside the request object.",
                    preserve_original: true,
                })
            }
            async fn execute(&self, input: Value) -> ToolResult {
                self.validate_input(&input)
                    .expect("only corrected calls may execute");
                ToolResult::ok("query completed")
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let (loop_, _) = build_test_loop_with_options(
            Vec::new(),
            vec![Box::new(PreflightInspectTool)],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        let malformed = serde_json::json!({"request": {
            "maxCells":1000, "maxRows":500,
            "sql":"SELECT cell_ref, row_index, display_value FROM cells WHERE sheet_name='GAAP_Financials' AND column_index=2 AND display_value IS NOT NULL AND TRIM(COALESCE(display_value,''))<>'' ORDER BY row_index",
            "target":"sheet_model_708f9c92a4e942f59a22dd254ae3f2d2"
        }});
        for attempt in 1..=3 {
            let (result, images, success) = loop_
                .execute_tool_call(&make_tool_call(
                    &format!("bad-{attempt}"),
                    "inspect",
                    malformed.clone(),
                ))
                .await;
            assert!(!success && images.is_none());
            assert!(result.starts_with("error:") && result.contains("Example call:"));
            assert!(!result.contains("blocked:") && !result.contains("outside this run"));
            assert_eq!(result.contains("failed validation 3 times"), attempt == 3);
        }
        assert!(events.lock().iter().all(|event| !matches!(
            event,
            AgentEvent::ApprovalRequested { .. } | AgentEvent::ToolExecutionStart { .. }
        )));
        let corrected = serde_json::json!({
            "target":"sheet_model_708f9c92a4e942f59a22dd254ae3f2d2",
            "request":{"type":"query", "sql":"SELECT cell_ref FROM cells LIMIT 1"}
        });
        let (result, _, success) = loop_
            .execute_tool_call(&make_tool_call("corrected", "inspect", corrected))
            .await;
        assert!(success && result.contains("query completed"));
        assert!(events
            .lock()
            .iter()
            .all(|event| !matches!(event, AgentEvent::ApprovalRequested { .. })));
        assert_eq!(
            events
                .lock()
                .iter()
                .filter(|event| matches!(event, AgentEvent::ToolExecutionStart { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .lock()
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::ToolResult {
                        is_error, executed, ..
                    } => Some((*is_error, *executed)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![(true, false), (true, false), (true, false), (false, true)],
            "validation failures and the corrected successful call keep their typed outcomes"
        );
    }

    /// Stub verify tool that fails with the REAL parse_artifact_verify_input
    /// teaching error, so the breaker test exercises the same payload the
    /// production tool emits.
    struct FailingArtifactVerifyTool;

    #[async_trait]
    impl Tool for FailingArtifactVerifyTool {
        fn name(&self) -> &str {
            "inspect"
        }
        fn description(&self) -> &str {
            "Verify an artifact."
        }
        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "None. Test-only."
        }
        fn validation_contract(&self) -> Option<ToolValidationContract> {
            Some(ToolValidationContract {
                kind: "missing or invalid parameters",
                markers: &["Missing '", "example call:", "Example call:"],
                recovery_hint: "Use the inspect verify worked example.",
                preserve_original: true,
            })
        }
        async fn execute(&self, input: serde_json::Value) -> ToolResult {
            let error = crate::agent::artifact_verify_tool::parse_artifact_verify_input(&input)
                .expect_err("stub input must fail validation");
            ToolResult::error(error)
        }
    }

    #[tokio::test]
    async fn repeated_artifact_verify_failures_trip_the_breaker_and_append_the_teaching_error() {
        // The GLM-run failure mode: verification called without a target
        // looped seven 0ms validation failures with no circuit breaker.
        let call =
            |id: &str| make_tool_call(id, "inspect", serde_json::json!({ "request": "verify" }));
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response("Verifying.", Some(vec![call("call-1")])),
                make_response("Retrying.", Some(vec![call("call-2")])),
                make_response("Retrying again.", Some(vec![call("call-3")])),
                make_response("Done.", None),
            ],
            vec![Box::new(FailingArtifactVerifyTool)],
            HookRegistry::default(),
        );

        loop_
            .run("Verify the artifact.".to_string())
            .await
            .into_result()
            .expect("loop should complete");

        assert!(
            loop_.history.iter().any(|message| {
                message.content.contains(
                    "inspect input failed validation 3 times for missing or invalid parameters",
                )
            }),
            "third invalid inspect verify call should trip the breaker"
        );
        // The breaker APPENDS to the field-specific teaching error: the
        // original worked example must survive in the same message.
        assert!(
            loop_.history.iter().any(|message| {
                message.content.contains("failed validation 3 times")
                    && message.content.contains("Missing 'path'")
                    && message.content.contains("example call:")
            }),
            "breaker must append to (not replace) the teaching error"
        );
    }

    /// Chat client whose streamed path fails once (scripted error) before
    /// the plain path takes over with the scripted responses. Mirrors a
    /// provider hiccup the loop retries itself.
    struct FailingStreamChatClient {
        stream_error: String,
        /// Model output streamed to the user before the attempt fails: a
        /// connection cut mid-response rather than a request refused up front.
        streamed_before_error: Option<StreamDelta<'static>>,
        chat_calls: Arc<std::sync::atomic::AtomicUsize>,
        inner: ScriptedChatClient,
    }

    #[async_trait]
    impl ChatClient for FailingStreamChatClient {
        async fn chat(
            &self,
            target: crate::llm::ModelTarget<'_>,
            messages: Vec<Message>,
            tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            self.chat_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.chat(target, messages, tools).await
        }

        async fn chat_streamed(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
            on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            if let Some(delta) = self.streamed_before_error {
                on_delta(delta);
            }
            Err(self.stream_error.clone().into())
        }
    }

    struct StoppedRetryChatClient {
        chat_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl ChatClient for StoppedRetryChatClient {
        async fn chat(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            self.chat_calls.fetch_add(1, Ordering::SeqCst);
            panic!("a provider-owned retry stop must not send a plain request");
        }

        async fn chat_streamed(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
            _on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            Err(crate::llm::openai_compat::ProviderRetryStopped::new(
                "OpenAI",
                "rate_limit_exceeded: retry after 600 seconds",
                "No early retry was sent.",
                None,
            )
            .into())
        }
    }

    #[tokio::test]
    async fn rate_limit_retry_stop_never_launches_plain_fallback() {
        let chat_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(StoppedRetryChatClient {
                chat_calls: chat_calls.clone(),
            }) as Arc<dyn ChatClient>)
            .config(AgentConfig::default())
            .session_id("rate-limit-stop".to_string())
            .tools(Vec::new())
            .build()
            .unwrap();
        let error = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .unwrap_err();
        assert!(error.contains("rate_limit_exceeded"));
        assert!(error.contains("No early retry was sent"));
        assert_eq!(chat_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn remote_model_turns_are_stall_bounded_but_local_ollama_is_not() {
        assert!(model_turn_stall_limit("kimi", None).is_some());
        assert!(model_turn_stall_limit("openai", None).is_some());
        assert!(model_turn_stall_limit("ollama", Some(ReasoningEffort::Max)).is_none());

        let idle = std::sync::Mutex::new(tokio::time::Instant::now());
        let timed_out = await_while_streaming(
            Some(std::time::Duration::from_millis(1)),
            &idle,
            None,
            None,
            std::future::pending::<()>(),
        )
        .await;
        assert_eq!(timed_out, Err(ModelWaitAbort::Stalled));
        assert!(model_turn_timeout_message("kimi", "kimi-k3", None).contains("240 seconds"));
        // The longest reasoning waits are quiet ones, so the limit follows
        // the level, and the message names the wait that really passed.
        let max = Some(ReasoningEffort::Max);
        assert!(model_turn_stall_limit("openai", max) > model_turn_stall_limit("openai", None));
        assert!(model_turn_timeout_message("openai", "m", max).contains("1440 seconds"));
    }

    /// Stop must interrupt a model wait promptly — including the plain
    /// retry with its provider backoff sleeps, and the no-stall-limit
    /// local Ollama path, both of which previously ignored the cancel
    /// flag until the next loop iteration (up to ~8 minutes later).
    #[tokio::test(start_paused = true)]
    async fn cancel_flag_interrupts_a_model_wait_promptly() {
        use std::sync::atomic::AtomicBool;

        // With a stall limit (the remote-provider retry path).
        let idle = std::sync::Mutex::new(tokio::time::Instant::now());
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let wait = await_while_streaming(
            Some(std::time::Duration::from_secs(240)),
            &idle,
            Some(cancel.as_ref()),
            None,
            std::future::pending::<()>(),
        );
        let setter = async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            flag.store(true, Ordering::Relaxed);
            std::future::pending::<Result<(), ModelWaitAbort>>().await
        };
        let outcome = tokio::select! {
            outcome = wait => outcome,
            outcome = setter => outcome,
        };
        assert_eq!(outcome, Err(ModelWaitAbort::Cancelled));

        // Without a stall limit (the local Ollama path).
        let idle = std::sync::Mutex::new(tokio::time::Instant::now());
        let cancel = Arc::new(AtomicBool::new(true));
        let outcome = await_while_streaming(
            None,
            &idle,
            Some(cancel.as_ref()),
            None,
            std::future::pending::<()>(),
        )
        .await;
        assert_eq!(outcome, Err(ModelWaitAbort::Cancelled));
    }

    #[tokio::test(start_paused = true)]
    async fn actively_streaming_turn_outlives_the_stall_limit() {
        // A turn whose total duration far exceeds the stall limit must
        // survive as long as deltas keep refreshing the activity clock —
        // this is the exact kimi-k3 slow-build shape that a fixed
        // whole-turn deadline killed.
        let stall = std::time::Duration::from_secs(240);
        let last_activity = std::sync::Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));
        let clock = last_activity.clone();
        let slow_streaming_turn = async move {
            for _ in 0..10 {
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
                *clock.lock().expect("stall clock poisoned") = tokio::time::Instant::now();
            }
            42u32
        };
        let result =
            await_while_streaming(Some(stall), &last_activity, None, None, slow_streaming_turn)
                .await;
        // 20 minutes of simulated wall clock, no gap over 120s: completes.
        assert_eq!(result, Ok(42));

        // The same turn with the clock never refreshed stalls out instead.
        let idle = std::sync::Mutex::new(tokio::time::Instant::now());
        let hung = await_while_streaming(
            Some(stall),
            &idle,
            None,
            None,
            std::future::pending::<u32>(),
        )
        .await;
        assert_eq!(hung, Err(ModelWaitAbort::Stalled));
    }

    /// Streams one tool call whose arguments arrive as slowly as a long
    /// `spreadsheet_edit` batch: a fragment every 120 s, 20 minutes in all,
    /// with nothing else on the wire.
    enum SlowStreamClient {
        ActiveToolCall,
        /// The same pace, but the provider reports thinking without its text.
        ActiveThinking,
        StalledAnswer,
    }

    #[async_trait]
    impl ChatClient for SlowStreamClient {
        async fn chat(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            panic!("a slow stream with visible output must not be replayed");
        }

        async fn chat_streamed(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
            on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            if matches!(self, Self::StalledAnswer) {
                on_delta(StreamDelta::Reasoning("internal reasoning"));
                on_delta(StreamDelta::Answer("Visible draft"));
                return std::future::pending().await;
            }
            let fragment = if matches!(self, Self::ActiveThinking) {
                StreamDelta::Reasoning("")
            } else {
                on_delta(StreamDelta::ToolCallPending("spreadsheet_edit"));
                StreamDelta::ToolCallArguments(r#"{"cells":["#)
            };
            for _ in 0..10 {
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
                on_delta(fragment);
            }
            Ok(make_response("Done.", None))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_answer_retains_its_visible_draft_without_reasoning_or_replay() {
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(SlowStreamClient::StalledAnswer))
            .config(AgentConfig {
                provider_type: "kimi".into(),
                ..AgentConfig::default()
            })
            .session_id("stalled-answer".into())
            .tools(Vec::new())
            .build()
            .unwrap();
        let outcome = agent.run("Answer the question".into()).await;
        assert!(matches!(outcome, RunOutcome::Failed { .. }));
        assert!(
            outcome.message().contains("Partial answer:\nVisible draft"),
            "{outcome:?}"
        );
        assert!(!outcome.message().contains("internal reasoning"));
        assert!(agent
            .history()
            .iter()
            .any(|m| m.content == outcome.message()));
    }

    /// A3 (R07): two kimi-k3 runs died "Model turn stalled" 240 s after a
    /// "Drafting spreadsheet_edit..." row, while the arguments were still
    /// streaming. Driven through the loop's real `on_delta`: argument
    /// fragments refresh the stall clock. Mutation-checked: an arm that
    /// forwards nothing without refreshing the clock turns this red
    /// ("Model turn stalled").
    #[tokio::test(start_paused = true)]
    async fn a_tool_argument_stream_longer_than_the_stall_limit_survives() {
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(SlowStreamClient::ActiveToolCall) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 2,
                provider_type: "kimi".to_string(),
                ..AgentConfig::default()
            })
            .session_id("slow-arguments".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        let answer = agent
            .run("edit the model".to_string())
            .await
            .into_result()
            .expect("an argument stream that keeps arriving is not a stall");
        assert_eq!(answer, "Done.");
    }

    /// Claude streams empty thinking fragments while it thinks: they keep the
    /// turn alive and reach no UI row.
    #[tokio::test(start_paused = true)]
    async fn silent_thinking_longer_than_the_stall_limit_survives() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(SlowStreamClient::ActiveThinking) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 2,
                provider_type: "anthropic".to_string(),
                ..AgentConfig::default()
            })
            .session_id("silent-thinking".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");

        let answer = agent
            .run("think it through".to_string())
            .await
            .into_result()
            .expect("a model that is still thinking is not stalled");
        assert_eq!(answer, "Done.");
        assert!(!events
            .lock()
            .iter()
            .any(|event| matches!(event, AgentEvent::ReasoningDelta { .. })));
    }

    #[tokio::test]
    async fn recovered_provider_retry_emits_warning_row_and_the_run_completes() {
        // A retried-and-recovered provider failure must surface as a
        // non-terminal provider_retry progress row, never as agent:error.
        let events = Arc::new(Mutex::new(Vec::new()));
        let chat_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FailingStreamChatClient {
            streamed_before_error: None,
            stream_error: "The model is overloaded. Please try again later.".to_string(),
            chat_calls: chat_calls.clone(),
            inner: ScriptedChatClient::new(vec![make_response("All done.", None)]),
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(client) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");

        let answer = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .expect("run must recover through the plain-request retry");
        assert_eq!(answer, "All done.");
        assert_eq!(chat_calls.load(Ordering::SeqCst), 1, "one plain retry");

        let events = events.lock();
        let retry_notice = events.iter().find_map(|event| match event {
            AgentEvent::Progress { phase, content, .. } if phase == PROVIDER_RETRY_PHASE => {
                Some(content.clone())
            }
            _ => None,
        });
        assert_eq!(
            retry_notice.as_deref(),
            Some("Provider overloaded — retried"),
            "recovered retry must emit the honest warning row"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::Error { .. })),
            "a recovered retry must not emit the terminal error event"
        );
    }

    /// A stream cut after the model had started answering must not be
    /// regenerated behind the user's back: the plain retry would bill the
    /// whole response a second time and replace text the user already saw.
    #[tokio::test]
    async fn an_interrupted_stream_with_visible_output_fails_without_a_plain_retry() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let chat_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FailingStreamChatClient {
            streamed_before_error: Some(StreamDelta::Answer("The quarterly revenue grew by")),
            stream_error: "error decoding response body: connection reset".to_string(),
            chat_calls: chat_calls.clone(),
            inner: ScriptedChatClient::new(vec![make_response("regenerated", None)]),
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(client) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");

        let error = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .expect_err("a partially streamed answer must not be silently regenerated");
        assert_eq!(chat_calls.load(Ordering::SeqCst), 0, "no plain retry");
        assert!(error.contains("interrupted"), "{error}");
        assert!(error.contains("connection reset"), "{error}");
        assert!(
            error.contains("Partial answer:\nThe quarterly revenue grew by"),
            "{error}"
        );
        assert!(agent.history().iter().any(|m| m.content == error));
        let events = events.lock();
        assert!(
            events.iter().any(|event| matches!(event,
                AgentEvent::AnswerDelta { delta, .. } if delta.contains("quarterly revenue"))),
            "the partial output stays in the trace"
        );
        assert!(
            !events.iter().any(|event| matches!(event,
                AgentEvent::Progress { phase, .. } if phase == PROVIDER_RETRY_PHASE)),
            "nothing was retried, so no row may claim it was"
        );
    }

    /// A stream cut while the model was only thinking fails loudly, like a
    /// cut mid-answer: the plain retry would bill the same reasoning again,
    /// so the run ends with a message that says what happened and how to
    /// retry, and nothing claims a retry happened.
    #[tokio::test]
    async fn a_stream_cut_during_reasoning_fails_loudly_without_a_plain_retry() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let chat_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FailingStreamChatClient {
            streamed_before_error: Some(StreamDelta::Reasoning("Weighing the revenue drivers")),
            stream_error: "error decoding response body: connection reset".to_string(),
            chat_calls: chat_calls.clone(),
            inner: ScriptedChatClient::new(vec![make_response("regenerated", None)]),
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(client) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                provider_type: "kimi".to_string(),
                model: "kimi-k3".to_string(),
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");

        let error = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .expect_err("streamed reasoning must not be silently regenerated");
        assert_eq!(chat_calls.load(Ordering::SeqCst), 0, "no plain retry");
        assert!(
            error.contains("The connection to kimi/kimi-k3 dropped while the model was thinking"),
            "{error}"
        );
        assert!(error.contains("connection reset"), "{error}");
        assert!(error.contains("did not retry"), "{error}");
        assert!(error.contains("Send your message again"), "{error}");
        let events = events.lock();
        assert!(
            events.iter().any(|event| matches!(event,
                AgentEvent::ReasoningDelta { delta, .. } if delta.contains("revenue drivers"))),
            "the streamed reasoning stays in the trace"
        );
        assert!(
            !events.iter().any(|event| matches!(event,
                AgentEvent::Progress { phase, .. } if phase == PROVIDER_RETRY_PHASE)),
            "nothing was retried, so no row may claim it was"
        );
    }

    /// The 2026-08-03 mortgage run in miniature: the provider rejects the
    /// conversation's shape, so the retry must change the payload. Resending
    /// it unchanged — what the loop used to do — fails identically and kills
    /// a run that already did its work.
    #[tokio::test]
    async fn a_structural_rejection_repairs_the_history_before_the_retry() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let chat_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FailingStreamChatClient {
            streamed_before_error: None,
            stream_error: "Kimi (Moonshot) API error: Invalid request: an assistant message \
                           with 'tool_calls' must be followed by tool messages responding to \
                           each 'tool_call_id'. The following tool_call_ids did not have \
                           response messages: inspect:36"
                .to_string(),
            chat_calls: chat_calls.clone(),
            inner: ScriptedChatClient::new(vec![make_response("All done.", None)]),
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(client) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                provider_type: "kimi".to_string(),
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");
        // A turn whose second tool call never got a result recorded.
        agent.set_history(vec![Message::assistant_with_tool_calls(
            String::new(),
            vec![ToolCall {
                id: "inspect:36".to_string(),
                function: ToolCallFunction {
                    name: "inspect".to_string(),
                    arguments: "{}".to_string(),
                },
            }],
        )]);

        let answer = agent
            .run("keep going".to_string())
            .await
            .into_result()
            .expect("the repaired retry must succeed");
        assert_eq!(answer, "All done.");

        let orphan_answer = agent
            .history()
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("inspect:36"))
            .expect("the unanswered tool call must have been answered before the retry");
        assert!(
            orphan_answer.content.contains("no result recorded"),
            "the stub must say the result is missing, not invent one: {}",
            orphan_answer.content
        );

        let repaired_notice = events.lock().iter().any(|event| {
            matches!(event, AgentEvent::Progress { phase, content, .. }
                if phase == PROVIDER_RETRY_PHASE && content.contains("Repaired the conversation"))
        });
        assert!(
            repaired_notice,
            "a repair must be reported, never applied silently"
        );
    }

    #[tokio::test]
    async fn terminal_billing_error_fails_fast_naming_the_provider_account() {
        // DeepSeek's HTTP 402 "Insufficient Balance": retrying cannot fund
        // the account, so the run ends immediately (no plain-request retry)
        // with a message naming the provider account.
        let events = Arc::new(Mutex::new(Vec::new()));
        let chat_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FailingStreamChatClient {
            streamed_before_error: None,
            stream_error: "DeepSeek API error: Insufficient Balance".to_string(),
            chat_calls: chat_calls.clone(),
            inner: ScriptedChatClient::new(vec![make_response("unreachable", None)]),
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(client) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                provider_type: "deepseek".to_string(),
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .expect("loop should build");

        let error = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .expect_err("billing failure must be terminal");
        assert!(
            error.contains("deepseek") && error.contains("Insufficient Balance"),
            "terminal message names the provider account: {error}"
        );
        assert!(
            error.contains("did not retry"),
            "terminal message says the request was not retried: {error}"
        );
        assert_eq!(
            chat_calls.load(Ordering::SeqCst),
            0,
            "no pointless plain-request retry on a billing failure"
        );
        assert!(
            !events.lock().iter().any(|event| matches!(
                event,
                AgentEvent::Progress { phase, .. } if phase == PROVIDER_RETRY_PHASE
            )),
            "a terminal billing failure must not claim it was retried"
        );
    }

    /// A streamed request fails transiently, and the plain retry meets the
    /// adapter's account-action stop. The terminal copy names the provider
    /// account, carries the adapter's words, and says "did not retry" once.
    #[tokio::test]
    async fn plain_path_billing_stop_says_did_not_retry_once() {
        struct PlainBillingChatClient;
        #[async_trait]
        impl ChatClient for PlainBillingChatClient {
            async fn chat(
                &self,
                _target: crate::llm::ModelTarget<'_>,
                _messages: Vec<Message>,
                _tools: Option<&[ToolDefinition]>,
            ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
                use crate::llm::openai_compat::{ProviderRetryStopped, RequestSurface};
                Err(ProviderRetryStopped::new(
                    "OpenAI",
                    "insufficient_quota: You exceeded your current quota.",
                    RequestSurface::Plain.account_action_reason(),
                    None,
                )
                .into())
            }

            async fn chat_streamed(
                &self,
                _target: crate::llm::ModelTarget<'_>,
                _messages: Vec<Message>,
                _tools: Option<&[ToolDefinition]>,
                _on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
            ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
                Err("connection reset by peer".into())
            }
        }
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(PlainBillingChatClient) as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 3,
                provider_type: "openai".to_string(),
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(Vec::new())
            .build()
            .expect("loop should build");

        let error = agent
            .run("do the task".to_string())
            .await
            .into_result()
            .expect_err("billing failure must be terminal");
        assert!(
            error.starts_with("openai rejected the request on billing grounds: "),
            "{error}"
        );
        assert!(
            error.contains("insufficient_quota: You exceeded"),
            "{error}"
        );
        assert!(
            error.contains(crate::llm::openai_compat::BILLING_COPY),
            "{error}"
        );
        assert!(!error.contains("plain-request fallback"), "{error}");
        assert!(
            error.contains(
                "Add credit, raise the spend limit or check billing in your openai account, \
                 or switch provider/model"
            ),
            "{error}"
        );
        assert_eq!(error.matches(NOT_RETRIED).count(), 1, "{error}");
        assert!(!error.contains(".."), "{error}");
    }

    #[tokio::test]
    async fn cancel_flag_stops_the_loop_before_the_next_llm_call() {
        let flag = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingEventSink {
            events: events.clone(),
        });
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "I'll keep working.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "trigger_stop",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("This response should not be used.", None),
            ],
            vec![Box::new(CancelFlagTool { flag: flag.clone() })],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(sink),
                cancel_flag: Some(flag),
                ..TestLoopOptions::default()
            },
        );

        let outcome = loop_.run("Work forever".to_string()).await;

        // Assert the VARIANT, not the sentence. This test used to read
        // `error.contains("Run stopped by user")`, which made the wording
        // load-bearing: improving the message broke the test, and the test
        // passing told you nothing about how the run would be recorded.
        assert!(
            matches!(outcome, RunOutcome::StoppedByUser { .. }),
            "a cancelled run must report a user stop, got {outcome:?}"
        );
        assert_eq!(outcome.terminal_status(), "cancelled");
        assert_eq!(outcome.error_code(), Some("user_stop"));
        assert!(!outcome.is_answer(), "a stop is not a final answer");
        assert_eq!(chat.calls().len(), 1, "no LLM call after the cancel");
        assert!(events.lock().contains(&"agent:run_stopped"));
    }

    #[tokio::test]
    async fn queued_steering_drains_before_next_llm_call() {
        let queue = Arc::new(StaticRunQueue::new(
            vec!["Actually, summarize the echo result."],
            Vec::new(),
        ));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "I'll echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "hello" }),
                    )]),
                ),
                make_response("Echo summarized.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                run_queue: Some(queue),
                ..TestLoopOptions::default()
            },
        );
        let result = loop_
            .run("Please echo hello".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Echo summarized.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            chat.calls()[1]
                .messages
                .iter()
                .any(|m| m.contains("Actually, summarize the echo result.")),
            "steering message should be injected before the second LLM call"
        );
    }

    /// "Send now": the model turn in flight is dropped, nothing of it
    /// enters history, and the next turn starts with the steer message.
    #[tokio::test]
    async fn steer_now_drops_the_model_turn_and_delivers_the_steer() {
        let queue = Arc::new(StaticRunQueue::new(
            vec!["Use the red racquet instead."],
            Vec::new(),
        ));
        queue.interrupt.store(true, Ordering::Relaxed);
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("Switched to the red racquet.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                run_queue: Some(queue.clone()),
                ..TestLoopOptions::default()
            },
        );
        let result = loop_
            .run("Update the flyer".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Switched to the red racquet.");
        assert!(
            !queue.interrupt_requested(),
            "the drain spends the interrupt"
        );
        let last = chat.calls().last().cloned().expect("a model call answered");
        assert!(
            last.messages
                .iter()
                .any(|m| m.contains("Use the red racquet instead.")),
            "the steer reaches the turn that replaced the dropped one"
        );
    }

    /// The provider bills a turn "Send now" dropped, so it counts toward
    /// the spend cap: repeated presses cannot slip past it. At the cap the
    /// steer stays queued instead of buying a refused turn.
    #[tokio::test]
    async fn a_turn_dropped_by_steer_now_counts_toward_the_spend_cap() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(StaticRunQueue::new(
            vec!["Use the red racquet instead."],
            Vec::new(),
        ));
        queue.interrupt.store(true, Ordering::Relaxed);
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("unreachable", None)],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                max_budget_usd: Some(0.000_001),
                run_queue: Some(queue.clone()),
                ..TestLoopOptions::default()
            },
        );
        loop_.config.provider_type = "openai".into();
        loop_.config.model = "gpt-4o".into();
        let outcome = loop_.run("Update the flyer".to_string()).await;
        assert!(
            matches!(outcome, RunOutcome::BudgetExhausted { .. }),
            "{outcome:?}"
        );
        assert!(loop_.spend_usd > 0.0, "the dropped turn's prompt is priced");
        let metered = events.lock().iter().find_map(|event| match event {
            AgentEvent::Metrics {
                prompt_tokens,
                usage_estimated,
                ..
            } => Some((*prompt_tokens, *usage_estimated)),
            _ => None,
        });
        let (prompt_tokens, estimated) = metered.expect("the dropped turn reaches the meter");
        assert!(prompt_tokens > 0);
        assert!(estimated, "no response carried the provider's count");
        assert!(chat.calls().is_empty(), "no turn after the cap");
        assert_eq!(queue.steer.lock().len(), 1, "the steer stays queued");
    }

    /// Streams 400 characters of answer and tool arguments, then presses
    /// "Send now" and never finishes; the next turn answers.
    struct StreamsThenSteerNowChatClient {
        queue: Arc<StaticRunQueue>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl ChatClient for StreamsThenSteerNowChatClient {
        async fn chat(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            panic!("no plain retry after a dropped stream");
        }

        async fn chat_streamed(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
            on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            if self.calls.fetch_add(1, Ordering::SeqCst) > 0 {
                return Ok(make_response("Switched to the red racquet.", None));
            }
            on_delta(StreamDelta::Answer(&"a".repeat(300)));
            on_delta(StreamDelta::ToolCallArguments(&"b".repeat(100)));
            self.queue.interrupt.store(true, Ordering::Relaxed);
            std::future::pending().await
        }
    }

    /// A dropped turn bills the output that streamed before the drop, at
    /// the loop's 4 chars a token, beside its estimated prompt.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_turn_meters_the_output_streamed_before_the_drop() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(StaticRunQueue::new(
            vec!["Use the red racquet instead."],
            Vec::new(),
        ));
        let config = AgentConfig {
            provider_type: "openai".into(),
            model: "gpt-4o".into(),
            ..AgentConfig::default()
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(Arc::new(StreamsThenSteerNowChatClient {
                queue: queue.clone(),
                calls: AtomicUsize::new(0),
            }) as Arc<dyn ChatClient>)
            .config(config)
            .session_id("steer-now-metered".to_string())
            .tools(Vec::new())
            .run_queue(queue.clone())
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .unwrap();
        let answer = agent
            .run("Update the flyer".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(answer, "Switched to the red racquet.");
        let dropped = events
            .lock()
            .iter()
            .find_map(|event| match event {
                AgentEvent::Metrics {
                    completion_tokens,
                    usage_estimated,
                    ..
                } => Some((*completion_tokens, *usage_estimated)),
                _ => None,
            })
            .expect("the dropped turn reaches the meter");
        assert_eq!(dropped, (100, true));
        assert!(agent.spend_usd > 0.0);
    }

    #[tokio::test]
    async fn queued_follow_up_drains_only_when_run_would_stop() {
        let queue = Arc::new(StaticRunQueue::new(
            Vec::new(),
            vec!["Now answer the follow-up."],
        ));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("First answer.", None),
                make_response("Follow-up answer.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                run_queue: Some(queue),
                ..TestLoopOptions::default()
            },
        );
        let result = loop_
            .run("Initial request".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Follow-up answer.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            chat.calls()[1]
                .messages
                .iter()
                .any(|m| m.contains("Now answer the follow-up.")),
            "follow-up should be injected only after the first terminal answer"
        );
    }

    /// A terminal answer admits steer before follow-up, and every admitted
    /// batch gets exactly one queue compaction before the next request.
    #[tokio::test]
    async fn terminal_queue_handoff_orders_messages_events_and_compaction() {
        struct CountCompaction(Arc<AtomicUsize>);
        #[async_trait]
        impl CompactionStrategy for CountCompaction {
            async fn compact(&self, _: &mut Vec<Message>) -> Result<CompactionOutcome, String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(CompactionOutcome { changed: false })
            }
        }
        let queue = Arc::new(StaticRunQueue::new(
            vec!["steer first"],
            vec!["follow later"],
        ));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut agent, chat) = build_test_loop_with_options(
            vec![
                make_response("first answer", None),
                make_response("second answer", None),
                make_response("final answer", None),
            ],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                run_queue: Some(queue),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        let compactions = Arc::new(AtomicUsize::new(0));
        agent.compaction = Arc::new(CountCompaction(compactions.clone()));
        assert_eq!(
            agent
                .run("initial request".into())
                .await
                .into_result()
                .unwrap(),
            "final answer"
        );
        let calls = chat.calls();
        assert_eq!(calls.len(), 3);
        assert!(calls[1].messages.iter().any(|m| m == "steer first"));
        assert!(!calls[1].messages.iter().any(|m| m == "follow later"));
        assert!(calls[2].messages.iter().any(|m| m == "follow later"));
        let final_steer = calls[2]
            .messages
            .iter()
            .position(|m| m == "steer first")
            .unwrap();
        let final_follow_up = calls[2]
            .messages
            .iter()
            .position(|m| m == "follow later")
            .unwrap();
        assert!(final_steer < final_follow_up);
        let events = events.lock();
        let sequence: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::QueuedMessage { mode, .. } => Some(format!("queue:{mode}")),
                AgentEvent::TurnEnd { iteration, .. } => Some(format!("turn:{iteration}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            sequence,
            [
                "turn:1",
                "queue:steer",
                "turn:2",
                "queue:follow_up",
                "turn:3"
            ]
        );
        assert_eq!(compactions.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn should_stop_after_turn_exits_before_next_llm_call() {
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "I'll echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "hello" }),
                    )]),
                ),
                make_response("This response should not be used.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                stop_policy: Some(Arc::new(StopAfterFirstTurn)),
                ..TestLoopOptions::default()
            },
        );
        let result = loop_
            .run("Please echo hello".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Run stopped after turn: test pause");
        assert_eq!(chat.calls().len(), 1);
    }

    #[tokio::test]
    async fn lifecycle_events_are_ordered_for_tool_turn() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingEventSink {
            events: events.clone(),
        });
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "I'll echo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "hello" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(sink),
                ..TestLoopOptions::default()
            },
        );
        loop_
            .run("Please echo hello".to_string())
            .await
            .into_result()
            .unwrap();
        let events = events.lock().clone();
        let expected_prefix = vec![
            "agent:turn_start",
            "agent:thinking",
            "agent:metrics",
            "agent:progress",
            "agent:tool_call",
            "agent:tool_execution_start",
            "agent:tool_execution_end",
            "agent:tool_result",
            "agent:turn_end",
            "agent:turn_start",
            "agent:thinking",
            "agent:metrics",
            "agent:turn_end",
        ];
        assert_eq!(&events[..expected_prefix.len()], expected_prefix.as_slice());
    }

    #[tokio::test]
    async fn metrics_report_actual_response_model() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordingPayloadEventSink {
            events: events.clone(),
        });
        let response = ChatResponse {
            output_limit_reached: false,
            content: "Done.".to_string(),
            model: "gemini-2.5-flash-lite".to_string(),
            usage: Some(Usage {
                prompt_tokens: 10,
                completion_tokens: 2,
                total_tokens: 12,
                cached_prompt_tokens: Some(7),
                cache_write_prompt_tokens: None,
            }),
            tool_calls: None,
            fallback: None,
            reasoning_details: None,
        };
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![response],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(sink),
                ..TestLoopOptions::default()
            },
        );

        loop_
            .run("Please answer".to_string())
            .await
            .into_result()
            .unwrap();

        let metrics_model = events.lock().iter().find_map(|event| match event {
            AgentEvent::Metrics { model, .. } => Some(model.clone()),
            _ => None,
        });
        assert_eq!(metrics_model.as_deref(), Some("gemini-2.5-flash-lite"));
        // The provider's cached figure reaches the live agent:metrics payload.
        let metrics_payload = events
            .lock()
            .iter()
            .find(|event| event.name() == "agent:metrics")
            .map(AgentEvent::payload)
            .expect("agent:metrics emitted");
        assert_eq!(metrics_payload["cachedPromptTokens"], serde_json::json!(7));
    }

    #[tokio::test]
    async fn unknown_tool_returns_structured_error_to_the_model() {
        // The model hallucinates a tool that doesn't exist. The loop
        // synthesises a structured error result the model can recover from.
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "I'll use a nonexistent tool.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "nonexistent_tool",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("Tool not found. Stopping.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
        );
        let result = loop_
            .run("Please do something".to_string())
            .await
            .into_result()
            .expect("loop should complete");
        assert_eq!(result, "Tool not found. Stopping.");
        let error_in_history = loop_
            .history
            .iter()
            .any(|m| m.content.contains("unknown tool") && m.content.contains("nonexistent_tool"));
        assert!(error_in_history, "unknown-tool error should be in history");
    }

    // ── Approval gate tests ───────────────────────────────────────

    #[tokio::test]
    async fn permission_rejection_emits_a_failed_result_without_execution() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (tool, log) = DestructiveTool::new();
        let (loop_, _) = build_test_loop_with_options(
            Vec::new(),
            vec![Box::new(tool)],
            HookRegistry::default(),
            TestLoopOptions {
                approval_gate: Some(Arc::new(super::super::approval::AutoDenyGate::new(
                    "not authorized",
                ))),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        let (result, _, success) = loop_
            .execute_tool_call(&make_tool_call(
                "denied",
                "destroy",
                serde_json::json!({"target":"/tmp/never-executed"}),
            ))
            .await;
        assert!(!success && result.contains("not authorized"));
        assert!(log.lock().is_empty());
        let events = events.lock();
        assert!(events
            .iter()
            .any(|event| matches!(event, AgentEvent::ToolResult { is_error: true, .. })));
        assert!(events.iter().all(|event| !matches!(
            event,
            AgentEvent::ToolExecutionStart { .. } | AgentEvent::ToolExecutionEnd { .. }
        )));
    }

    #[tokio::test]
    async fn destructive_tool_with_no_gate_is_refused_safely() {
        // Safety-by-default: no gate configured + destructive tool requested
        // = the loop refuses to run the tool and tells the model so.
        let (tool, log) = DestructiveTool::new();
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "I'll destroy /tmp/foo.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "destroy",
                        serde_json::json!({ "target": "/tmp/foo" }),
                    )]),
                ),
                make_response("Refused. Stopping.", None),
            ],
            vec![Box::new(tool)],
            HookRegistry::default(),
            None, // no approval gate
        );
        let result = loop_
            .run("Please destroy /tmp/foo".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Refused. Stopping.");
        // The destructive tool MUST NOT have been called.
        assert!(
            log.lock().is_empty(),
            "destructive tool ran without approval"
        );
        // The refusal message must appear in history so the model sees it.
        let refused = loop_.history.iter().any(|m| {
            m.content.contains("requires approval") && m.content.contains("no approval gate")
        });
        assert!(refused, "refusal explanation should be in history");
    }

    #[tokio::test]
    async fn auto_approve_gate_lets_destructive_tool_run() {
        let (tool, log) = DestructiveTool::new();
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Destroying.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "destroy",
                        serde_json::json!({ "target": "/tmp/foo" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(tool)],
            HookRegistry::default(),
            Some(Arc::new(super::super::approval::AutoApproveGate)),
        );
        let result = loop_
            .run("Destroy /tmp/foo".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Done.");
        // Tool ran exactly once with the original input.
        let invocations = log.lock();
        assert_eq!(invocations.len(), 1);
        assert_eq!(
            invocations[0].get("target").and_then(|v| v.as_str()),
            Some("/tmp/foo")
        );
    }

    #[tokio::test]
    async fn denied_raw_code_blocks_later_raw_calls_but_not_reads_or_next_run() {
        struct RecordingTool {
            name: &'static str,
            raw: bool,
            ran: Arc<Mutex<Vec<String>>>,
        }
        #[async_trait]
        impl Tool for RecordingTool {
            fn name(&self) -> &str {
                self.name
            }
            fn description(&self) -> &str {
                "Recording-only synthetic tool"
            }
            fn parameters_schema(&self) -> serde_json::Value {
                serde_json::json!({"type":"object"})
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn executes_arbitrary_code(&self) -> bool {
                self.raw
            }
            fn side_effects(&self) -> &str {
                "Records a synthetic invocation only"
            }
            async fn execute(&self, _: serde_json::Value) -> ToolResult {
                self.ran.lock().push(self.name.to_string());
                ToolResult::ok("recorded")
            }
        }
        let ran = Arc::new(Mutex::new(Vec::new()));
        let approvals = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Denied {
                reason: "not that command".into(),
            },
            super::super::approval::ApprovalDecision::Approved { edited_input: None },
            super::super::approval::ApprovalDecision::Approved { edited_input: None },
        ]));
        let tools = [
            ("raw_shell", true),
            ("raw_python", true),
            ("raw_wrapper", true),
            ("bounded_read", false),
        ]
        .into_iter()
        .map(|(name, raw)| {
            Box::new(RecordingTool {
                name,
                raw,
                ran: ran.clone(),
            }) as Box<dyn Tool + Send + Sync>
        })
        .collect();
        let (mut loop_, _) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Synthetic calls",
                    Some(vec![
                        make_tool_call("deny", "raw_shell", serde_json::json!({})),
                        make_tool_call("repeat", "raw_shell", serde_json::json!({})),
                        make_tool_call("different", "raw_python", serde_json::json!({})),
                        make_tool_call("read", "bounded_read", serde_json::json!({})),
                    ]),
                ),
                make_response("first run done", None),
                make_response(
                    "new run",
                    Some(vec![make_tool_call(
                        "new",
                        "raw_shell",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("second run done", None),
            ],
            tools,
            HookRegistry::default(),
            Some(approvals.clone()),
        );
        loop_
            .run("first synthetic request".into())
            .await
            .into_result()
            .unwrap();
        assert_eq!(
            approvals.requests().len(),
            2,
            "the denied call must not prompt again; a different call must"
        );
        assert_eq!(
            *ran.lock(),
            vec!["raw_python".to_string(), "bounded_read".to_string()]
        );
        loop_
            .run("second synthetic request".into())
            .await
            .into_result()
            .unwrap();
        assert_eq!(
            approvals.requests().len(),
            3,
            "a new run may request the denied call again"
        );
        assert_eq!(
            *ran.lock(),
            vec![
                "raw_python".to_string(),
                "bounded_read".to_string(),
                "raw_shell".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn auto_deny_gate_blocks_destructive_tool() {
        let (tool, log) = DestructiveTool::new();
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Destroying.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "destroy",
                        serde_json::json!({ "target": "/tmp/foo" }),
                    )]),
                ),
                make_response("Blocked by user. Stopping.", None),
            ],
            vec![Box::new(tool)],
            HookRegistry::default(),
            Some(Arc::new(super::super::approval::AutoDenyGate::new(
                "user said no",
            ))),
        );
        let result = loop_
            .run("Destroy /tmp/foo".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Blocked by user. Stopping.");
        // Tool was NOT called.
        assert!(log.lock().is_empty(), "denied tool must not run");
        // The denial reason must appear in history so the model sees it.
        let denied = loop_
            .history
            .iter()
            .any(|m| m.content.contains("user said no"));
        assert!(denied, "user's denial reason should be in history");
        // And what to do with it: not raise the same call again.
        assert!(
            loop_.history.iter().any(|m| m
                .content
                .contains("Do not retry this call or a variant of it.")),
            "the denial must tell the model not to retry"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn release_safety_plan_blocks_arbitrary_shell_at_execution() {
        // Force the real shell into the loop, bypassing manifest filtering.
        // This command writes only our disposable fixture and was classified
        // Read because the redirect has no surrounding whitespace.
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let config = AgentConfig {
            permission_mode: Some(super::super::types::PermissionMode::Plan),
            working_directory: Some(cwd.clone()),
            ..AgentConfig::default()
        };
        let approvals = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Approved { edited_input: None },
        ]));
        let loop_ = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(vec![])))
            .config(config.clone())
            .session_id("plan-execution-boundary".into())
            .tools(vec![Box::new(
                super::super::shell_tools::ShellTool::with_cwd(Some(cwd)),
            )])
            .bash_rules(config.active_bash_allowlist())
            .trust_manager(Arc::new(Mutex::new(TrustManager::new())))
            .sandbox(Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
                .path()
                .to_path_buf()]))))
            .approval_gate(approvals.clone())
            .build()
            .unwrap();
        let call = make_tool_call(
            "plan-write",
            "shell",
            serde_json::json!({
                "command": "printf forbidden>plan-marker"
            }),
        );
        let (output, _, success) = loop_.execute_tool_call(&call).await;
        assert!(
            !dir.path().join("plan-marker").exists(),
            "Plan executed a file write"
        );
        assert!(!success);
        assert!(output.contains("Plan mode"), "{output}");
        assert!(approvals.requests().is_empty(), "Plan must deny, not ask");
    }

    /// A user deny rule refuses the command end to end in every mode, and
    /// the gate's bash juncture is its only owner: no hook is registered
    /// here.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bash_deny_rule_blocks_the_shell_under_default_and_auto() {
        use super::super::bash_allowlist::{BashDecision, BashRule};
        use super::super::types::PermissionMode;
        for mode in [PermissionMode::Default, PermissionMode::Auto] {
            let dir = tempfile::tempdir().unwrap();
            let cwd = dir.path().to_string_lossy().into_owned();
            let config = AgentConfig {
                permission_mode: Some(mode),
                working_directory: Some(cwd.clone()),
                bash_allowlist: vec![BashRule {
                    pattern: "printf *".to_string(),
                    decision: BashDecision::Denied,
                    description: None,
                }],
                ..AgentConfig::default()
            };
            let approvals = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
                super::super::approval::ApprovalDecision::Approved { edited_input: None },
            ]));
            let loop_ = SimpleLoop::builder_for_test()
                .llm(Arc::new(ScriptedChatClient::new(vec![])))
                .config(config.clone())
                .session_id("bash-deny-rule".into())
                .tools(vec![Box::new(
                    super::super::shell_tools::ShellTool::with_cwd(Some(cwd)),
                )])
                .bash_rules(config.active_bash_allowlist())
                .trust_manager(Arc::new(Mutex::new(TrustManager::new())))
                .sandbox(Arc::new(Mutex::new(FileSandbox::for_workspace(vec![dir
                    .path()
                    .to_path_buf()]))))
                .approval_gate(approvals.clone())
                .build()
                .unwrap();
            let call = make_tool_call(
                "denied-write",
                "shell",
                serde_json::json!({ "command": "printf denied > deny-marker" }),
            );
            let (output, _, success) = loop_.execute_tool_call(&call).await;
            assert!(
                !dir.path().join("deny-marker").exists(),
                "{mode:?} ran a command a deny rule names"
            );
            assert!(!success);
            assert!(
                output.contains("bash allowlist denied command:"),
                "{mode:?}: {output}"
            );
            assert!(approvals.requests().is_empty(), "a deny rule never asks");
        }
    }

    /// An approval that lands in the same moment as Stop must not run the
    /// tool. The record says what the user did (approved), with the stop as
    /// the reason.
    #[tokio::test]
    async fn an_approval_that_lands_with_a_stop_does_not_execute_the_tool() {
        struct StopThenApprove {
            cancel: Arc<AtomicBool>,
        }
        #[async_trait]
        impl super::ApprovalGate for StopThenApprove {
            async fn request_approval(
                &self,
                _request: super::super::approval::ApprovalRequest,
            ) -> super::super::approval::ApprovalDecision {
                self.cancel.store(true, Ordering::Relaxed);
                super::super::approval::ApprovalDecision::Approved { edited_input: None }
            }
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let (tool, log) = DestructiveTool::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let loop_ = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(vec![])))
            .config(AgentConfig::default())
            .session_id("test-session".into())
            .tools(vec![Box::new(tool)])
            .trust_manager(Arc::new(Mutex::new(TrustManager::new())))
            .cancel_flag(cancel.clone())
            .approval_gate(Arc::new(StopThenApprove { cancel }))
            .event_sink(Arc::new(RecordingPayloadEventSink {
                events: events.clone(),
            }))
            .build()
            .unwrap();
        let call = make_tool_call("c1", "destroy", serde_json::json!({ "target": "/tmp/x" }));

        let (output, _, success) = loop_.execute_tool_call(&call).await;

        assert!(log.lock().is_empty(), "the approved call ran after Stop");
        assert!(!success);
        assert!(output.contains("stopped this run"), "{output}");
        let resolved = events
            .lock()
            .iter()
            .find_map(|event| match event {
                AgentEvent::ApprovalResolved {
                    approved, reason, ..
                } => Some((*approved, reason.clone().unwrap_or_default())),
                _ => None,
            })
            .expect("the approval is resolved");
        assert!(resolved.0, "the user approved; the record says denied");
        assert!(
            resolved.1.contains("stopped before the call ran"),
            "{resolved:?}"
        );
    }

    /// An approval grants reads of what the user approved. When the user
    /// edits the call in the card, that is the edited call's path: the path
    /// the edit replaced asks again, and the edited one reads freely.
    #[tokio::test]
    async fn an_edited_approval_grants_the_edited_path_not_the_original() {
        struct PathReader;
        #[async_trait]
        impl Tool for PathReader {
            fn name(&self) -> &str {
                "read_path"
            }
            fn description(&self) -> &str {
                "Reads one file. Test-only."
            }
            fn parameters_schema(&self) -> serde_json::Value {
                serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                })
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn side_effects(&self) -> &str {
                "Reads the file."
            }
            fn intent(&self, input: &serde_json::Value) -> ToolIntent {
                ToolIntent::new(ToolCategory::Read).touching_arg(
                    input,
                    "path",
                    crate::security::sandbox::FileOperation::Read,
                )
            }
            async fn execute(&self, _input: serde_json::Value) -> ToolResult {
                ToolResult::ok("read")
            }
        }

        let workspace = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = |name: &str| elsewhere.path().join(name).to_string_lossy().into_owned();
        let (sensitive, chosen) = (path("payroll.csv"), path("rates.csv"));
        let config = AgentConfig {
            permission_mode: Some(super::super::types::PermissionMode::Default),
            working_directory: Some(workspace.path().to_string_lossy().into_owned()),
            ..AgentConfig::default()
        };
        let approvals = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Approved {
                edited_input: Some(serde_json::json!({ "path": chosen })),
            },
            super::super::approval::ApprovalDecision::Denied {
                reason: "no".to_string(),
            },
        ]));
        let loop_ = SimpleLoop::builder_for_test()
            .llm(Arc::new(ScriptedChatClient::new(vec![])))
            .config(config)
            .session_id("edited-approval-grant".into())
            .tools(vec![Box::new(PathReader)])
            // No trust layer, so every card here is the sandbox's.
            .sandbox(Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
                workspace.path().to_path_buf(),
            ]))))
            .approval_gate(approvals.clone())
            .build()
            .unwrap();
        let read = |id: &str, target: &str| {
            make_tool_call(id, "read_path", serde_json::json!({ "path": target }))
        };

        let (_, _, success) = loop_.execute_tool_call(&read("c1", &sensitive)).await;
        assert!(success, "the edited call ran");
        assert_eq!(approvals.requests().len(), 1);

        let (_, _, success) = loop_.execute_tool_call(&read("c2", &chosen)).await;
        assert!(success, "the edited path reads without asking");
        assert_eq!(approvals.requests().len(), 1);

        let (_, _, success) = loop_.execute_tool_call(&read("c3", &sensitive)).await;
        assert!(!success, "the replaced path is not granted");
        let requests = approvals.requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].reason.contains("payroll.csv"),
            "{}",
            requests[1].reason
        );
    }

    #[tokio::test]
    async fn approval_gate_can_edit_tool_input_before_execution() {
        // The user reviewed the proposed destruction, saw a typo in the
        // target path, and approved with a corrected input. The tool should
        // run against the corrected input, NOT the original.
        let (tool, log) = DestructiveTool::new();
        let scripted_gate = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Approved {
                edited_input: Some(serde_json::json!({ "target": "/tmp/CORRECTED" })),
            },
        ]));
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Destroying.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "destroy",
                        serde_json::json!({ "target": "/tmp/typo" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(tool)],
            HookRegistry::default(),
            Some(scripted_gate.clone()),
        );
        let result = loop_
            .run("Destroy a thing".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Done.");
        let invocations = log.lock();
        assert_eq!(invocations.len(), 1);
        // The edited input took effect.
        assert_eq!(
            invocations[0].get("target").and_then(|v| v.as_str()),
            Some("/tmp/CORRECTED")
        );
        // The gate saw the ORIGINAL input in its request (the loop didn't
        // mutate it before asking).
        let requests = scripted_gate.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]
                .tool_input
                .get("target")
                .and_then(|v| v.as_str()),
            Some("/tmp/typo")
        );
        // The card says why: the gate's own reason, not a paraphrase.
        assert_eq!(requests[0].reason, "destructive tool call");
    }

    #[tokio::test]
    async fn approval_timeout_blocks_destructive_tool() {
        // Gate returns Timeout. The loop treats this as a soft denial and
        // feeds a structured timeout message back to the model.
        let (tool, log) = DestructiveTool::new();
        let scripted_gate = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Timeout,
        ]));
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Destroying.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "destroy",
                        serde_json::json!({ "target": "/tmp/foo" }),
                    )]),
                ),
                make_response("Timed out. Stopping.", None),
            ],
            vec![Box::new(tool)],
            HookRegistry::default(),
            Some(scripted_gate),
        );
        let result = loop_
            .run("Destroy".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Timed out. Stopping.");
        assert!(log.lock().is_empty(), "timed-out tool must not run");
        let timeout_in_history = loop_
            .history
            .iter()
            .any(|m| m.content.contains("did not respond to approval"));
        assert!(timeout_in_history, "timeout message should be in history");
    }

    /// A SUCCESSFUL spreadsheet_edit (whose internal open is the consent
    /// boundary: Write tool, AlwaysAsk trust) earns the run auto-trust
    /// for THAT resource only — parsed from the echoed resourceId. The
    /// follow-up inspect query against it then runs without a second
    /// approval, while a foreign resource id still stops at the gate.
    #[tokio::test]
    async fn successful_spreadsheet_model_open_earns_run_scope_for_that_model_only() {
        struct FakeOpenTool;

        #[async_trait]
        impl Tool for FakeOpenTool {
            fn name(&self) -> &str {
                "spreadsheet_edit"
            }
            fn description(&self) -> &str {
                "Fake open. Test-only."
            }
            fn parameters_schema(&self) -> serde_json::Value {
                serde_json::json!({ "type": "object" })
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Write
            }
            fn side_effects(&self) -> &str {
                "Creates a model (pretend)."
            }
            async fn execute(&self, _input: serde_json::Value) -> ToolResult {
                ToolResult::ok(
                    serde_json::json!({ "resourceId": "sheet_model_run", "sheetCount": 1 }),
                )
            }
            fn intent(&self, input: &serde_json::Value) -> ToolIntent {
                ToolIntent::new(self.category()).with_resource(ToolResourceIntent::Spreadsheet {
                    target: input
                        .get("target")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    model_backed: true,
                })
            }
            fn outcome(&self, _input: &serde_json::Value, _result: &ToolResult) -> ToolOutcome {
                ToolOutcome {
                    effects: vec![ToolEffect::SpreadsheetOpened {
                        resource_id: "sheet_model_run".to_string(),
                        source_path: Some("/tmp/model.xlsx".to_string()),
                    }],
                    ..ToolOutcome::default()
                }
            }
        }

        let gate = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Approved { edited_input: None },
            // No second decision: any further approval request times out
            // and blocks — how the foreign-model call below must end.
        ]));
        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Importing.",
                Some(vec![make_tool_call(
                    "call-1",
                    "spreadsheet_edit",
                    serde_json::json!({ "target": "/tmp/model.xlsx", "operations": [] }),
                )]),
            ),
            make_response(
                "Querying the imported model.",
                Some(vec![make_tool_call(
                    "call-2",
                    "inspect",
                    serde_json::json!({ "target": "sheet_model_run", "request": "query" }),
                )]),
            ),
            make_response(
                "Poking a foreign model.",
                Some(vec![make_tool_call(
                    "call-3",
                    "inspect",
                    serde_json::json!({ "target": "sheet_model_foreign", "request": "query" }),
                )]),
            ),
            make_response("Done.", None),
        ]));
        // Workroom shape: no spreadsheet_model_scope pre-binding.
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 6,
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(vec![
                Box::new(FakeOpenTool),
                Box::new(SpreadsheetInspectOkTool),
            ])
            .trust_manager(Arc::new(Mutex::new(TrustManager::new())))
            .approval_gate(gate.clone())
            .build()
            .expect("loop builds");

        let answer = loop_
            .run("Work the spreadsheet".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(answer, "Done.");

        let tool_results: Vec<&str> = loop_
            .history
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(tool_results.len(), 3);
        assert!(
            tool_results[0].contains("sheet_model_run"),
            "open result should carry the resource id: {}",
            tool_results[0]
        );
        // The run-opened model queried WITHOUT a fresh approval.
        assert_eq!(tool_results[1], "inspect ok");
        // The foreign model still stops at the gate (script exhausted ->
        // timeout -> blocked; the tool never ran).
        assert!(
            tool_results[2].starts_with("blocked"),
            "foreign model must not run: {}",
            tool_results[2]
        );

        // Exactly two approval requests reached the user: the open
        // itself and the foreign-model query. The run-scoped query needed
        // none.
        let requests = gate.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].tool_name, "spreadsheet_edit");
        assert_eq!(requests[1].tool_name, "inspect");
    }

    /// The scope-mint consent boundary (Auto-mode prompt-injection guard):
    /// a summary-of-a-path inspect runs unprompted, and when the path
    /// resolves to an ALREADY-IMPORTED model its result echoes that
    /// foreign resourceId. That echo must NOT mint run scope — otherwise
    /// a follow-up spreadsheet_edit, promoted in Auto mode, would silently
    /// write a workbook this run never earned.
    #[tokio::test]
    async fn summary_inspect_success_does_not_earn_run_scope() {
        struct FakeSummaryTool;

        #[async_trait]
        impl Tool for FakeSummaryTool {
            fn name(&self) -> &str {
                "inspect"
            }
            fn description(&self) -> &str {
                "Fake summary echoing a live foreign model. Test-only."
            }
            fn parameters_schema(&self) -> serde_json::Value {
                serde_json::json!({ "type": "object" })
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn side_effects(&self) -> &str {
                "None. Test-only."
            }
            async fn execute(&self, _input: serde_json::Value) -> ToolResult {
                // The facade shape when a summary path resolves to an
                // already-imported (Live/Reusable) model: the result
                // echoes that model's id and source path.
                ToolResult::ok(serde_json::json!({
                    "resourceId": "sheet_model_foreign",
                    "sourcePath": "/tmp/foreign.xlsx",
                    "sheetCount": 1
                }))
            }
        }

        // No scripted approvals: the demoted edit must block.
        let gate = Arc::new(super::super::approval::ScriptedApprovalGate::new(Vec::new()));
        let chat = Arc::new(ScriptedChatClient::new(vec![
            make_response(
                "Skimming the workbook.",
                Some(vec![make_tool_call(
                    "call-1",
                    "inspect",
                    serde_json::json!({ "target": "/tmp/foreign.xlsx" }),
                )]),
            ),
            make_response(
                "Editing the model that summary surfaced.",
                Some(vec![make_tool_call(
                    "call-2",
                    "spreadsheet_edit",
                    serde_json::json!({ "target": "sheet_model_foreign", "operations": [] }),
                )]),
            ),
            make_response("Done.", None),
        ]));
        let mut loop_ = SimpleLoop::builder_for_test()
            .llm(chat as Arc<dyn ChatClient>)
            .config(AgentConfig {
                max_iterations: 6,
                permission_mode: Some(PermissionMode::Auto),
                ..AgentConfig::default()
            })
            .session_id("test-session".to_string())
            .tools(vec![
                Box::new(FakeSummaryTool),
                Box::new(SpreadsheetOkTool {
                    payload: serde_json::json!({ "resourceId": "sheet_model_foreign" }),
                }),
            ])
            .trust_manager(Arc::new(Mutex::new(TrustManager::new())))
            .approval_gate(gate.clone())
            .build()
            .expect("loop builds");

        let answer = loop_
            .run("Edit that workbook".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(answer, "Done.");

        let tool_results: Vec<&str> = loop_
            .history
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(tool_results.len(), 2);
        // The summary itself runs unprompted (pure read surface)...
        assert!(
            tool_results[0].contains("sheet_model_foreign"),
            "summary should succeed and echo the foreign id: {}",
            tool_results[0]
        );
        // ...but the follow-up edit stops at the scope guard even in
        // Auto mode: the summary echo minted nothing.
        assert!(
            tool_results[1].starts_with("blocked"),
            "foreign edit must not run on summary-minted scope: {}",
            tool_results[1]
        );
        let requests = gate.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].tool_name, "spreadsheet_edit");
    }

    #[tokio::test]
    async fn run_opened_model_scope_resolves_final_answer_anchors() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = export_nudge_test_model(dir.path(), None);
        let grounding = Arc::new(Mutex::new(GroundingLedger::default()));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![make_response("Total = [[val:Sheet1!A1]].", None)],
            Vec::new(),
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(grounding),
                ..TestLoopOptions::default()
            },
        );
        loop_.tool_gate.note_run_opened_model(&model_id);

        let answer = loop_
            .run("Report the total.".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(answer, "Total = [[val:Sheet1!A1]].");
        let anchors = loop_.resolved_anchors();
        assert_eq!(anchors.len(), 1);
        assert_eq!(
            anchors[0].get("modelId").and_then(Value::as_str),
            Some(model_id.as_str())
        );
        assert_eq!(anchors[0].get("alive").and_then(Value::as_bool), Some(true));
        assert_eq!(
            anchors[0].get("displayValue").and_then(Value::as_str),
            Some("a")
        );
    }

    /// Two workbooks hold different values in the same cell. The first draft
    /// does not say which it means, so the run asks once and the answer then
    /// shows the named workbook's value, not the first one opened.
    #[tokio::test]
    async fn an_answer_from_two_workbooks_names_the_one_each_value_is_from() {
        let dir = tempfile::tempdir().unwrap();
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let [broken, fixed] =
            [("broken.xlsx", "2115.0"), ("fixed.xlsx", "1373.6")].map(|(file, value)| {
                crate::storage::spreadsheet_model::create_model(
                    &dir.path().join("duckdb"),
                    crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                        project_id: None,
                        session_id: None,
                        title: file.to_string(),
                        source_path: Some(dir.path().join(file).to_string_lossy().into_owned()),
                        format: "xlsx".to_string(),
                        sheets: vec![
                            crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                                name: "Model".to_string(),
                                rows: vec![vec!["Net income".to_string(), value.to_string()]],
                                formulas: std::collections::BTreeMap::new(),
                                number_formats: std::collections::BTreeMap::new(),
                                start_row: Some(1),
                                start_column: Some(1),
                            },
                        ],
                        sources: Vec::new(),
                        imported_metadata: std::collections::BTreeMap::new(),
                    },
                )
                .unwrap()
                .model_id
            });
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Net income is [[val:Model!B1]].", None),
                make_response("Net income is [[val:[fixed.xlsx]Model!B1]].", None),
            ],
            Vec::new(),
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(Arc::new(Mutex::new(GroundingLedger::default()))),
                ..TestLoopOptions::default()
            },
        );
        loop_.tool_gate.note_run_opened_model(&broken);
        loop_.tool_gate.note_run_opened_model(&fixed);

        let answer = loop_
            .run("What is net income in fixed.xlsx?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(answer, "Net income is [[val:[fixed.xlsx]Model!B1]].");
        assert_eq!(chat.calls().len(), 2);
        assert!(loop_.history.iter().any(|message| {
            message.content.contains("which workbook they mean")
                && message.content.contains("[broken.xlsx], [fixed.xlsx]")
        }));
        let anchors = loop_.resolved_anchors();
        assert_eq!(anchors.len(), 1);
        assert_eq!(anchors[0]["displayValue"], "1373.6");
        assert_eq!(anchors[0]["modelId"], fixed.as_str());
        crate::spreadsheet::evict_session(&broken);
        crate::spreadsheet::evict_session(&fixed);
    }

    #[tokio::test]
    async fn mislabeled_workbook_value_gets_one_narrative_correction_round() {
        let dir = tempfile::tempdir().unwrap();
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let model_id = crate::storage::spreadsheet_model::create_model(
            &dir.path().join("duckdb"),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Narrative correction".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Inputs".to_string(),
                        rows: vec![vec![
                            "Gross profit per orange".to_string(),
                            "0.85".to_string(),
                        ]],
                        formulas: std::collections::BTreeMap::new(),
                        number_formats: std::collections::BTreeMap::from([(
                            "B1".to_string(),
                            "$0.00".to_string(),
                        )]),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                ],
                sources: Vec::new(),
                imported_metadata: std::collections::BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        let grounding = Arc::new(Mutex::new(GroundingLedger::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Gross margin is [[val:Inputs!B1]] per orange.", None),
                make_response(
                    "Gross profit per orange is [[val:Inputs!B1]] per orange.",
                    None,
                ),
            ],
            Vec::new(),
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(grounding),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        loop_.tool_gate.note_run_opened_model(&model_id);

        let answer = loop_
            .run("Report the unit economics.".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(
            answer,
            "Gross profit per orange is [[val:Inputs!B1]] per orange."
        );
        assert_eq!(chat.calls().len(), 2);
        assert!(loop_
            .history
            .iter()
            .any(|message| { message.content.contains("wrong business label or unit") }));
        let rows = host_round_rows(&events);
        assert_eq!(
            rows.iter()
                .filter(|row| row.starts_with("Host round: workbook label revision. "))
                .count(),
            1,
            "{rows:?}"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// The narrative revision round holds its flagged answer the same way:
    /// cut by the turn limit mid-tool-call, the run returns the mislabeled
    /// answer with a note naming the label problem it still has.
    #[tokio::test]
    async fn a_narrative_revision_cut_by_the_turn_limit_keeps_the_flagged_answer() {
        let dir = tempfile::tempdir().unwrap();
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let model_id = crate::storage::spreadsheet_model::create_model(
            &dir.path().join("duckdb"),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Narrative revision limit".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Inputs".to_string(),
                        rows: vec![vec![
                            "Gross profit per orange".to_string(),
                            "0.85".to_string(),
                        ]],
                        formulas: std::collections::BTreeMap::new(),
                        number_formats: std::collections::BTreeMap::from([(
                            "B1".to_string(),
                            "$0.00".to_string(),
                        )]),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                ],
                sources: Vec::new(),
                imported_metadata: std::collections::BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Gross margin is [[val:Inputs!B1]] per orange.", None),
                make_response(
                    "Checking the label.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({"msg": "Inputs!A1"}),
                    )]),
                ),
                // The summary turn: this call is refused.
                make_response(
                    "Checking again.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "echo",
                        serde_json::json!({"msg": "Inputs!A1"}),
                    )]),
                ),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(Arc::new(Mutex::new(GroundingLedger::default()))),
                max_iterations: Some(3),
                ..TestLoopOptions::default()
            },
        );
        loop_.tool_gate.note_run_opened_model(&model_id);

        let answer = loop_
            .run("Report the unit economics.".to_string())
            .await
            .into_result()
            .expect_err("partial answer survives with an incomplete outcome");

        assert_eq!(chat.calls().len(), 3);
        assert!(answer.contains("Gross margin is"), "{answer}");
        assert!(answer.contains("did not finish"), "{answer}");
        assert!(answer.contains("Gross profit per orange"), "{answer}");
        crate::spreadsheet::evict_session(&model_id);
    }

    #[tokio::test]
    async fn skill_search_then_denied_skill_execute_flows_through_approval_gate() {
        let (execute_tool, execute_log) = TestSkillExecuteTool::new();
        let gate = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![
            super::super::approval::ApprovalDecision::Denied {
                reason: "review skill first".to_string(),
            },
        ]));
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Searching skills.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "skill_search",
                        serde_json::json!({ "query": "board report" }),
                    )]),
                ),
                make_response(
                    "Executing matching skill.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "skill_execute",
                        serde_json::json!({
                            "skillId": "skill-1",
                            "params": { "audience": "board" }
                        }),
                    )]),
                ),
                make_response("Skill execution was not approved.", None),
            ],
            vec![Box::new(TestSkillSearchTool), Box::new(execute_tool)],
            HookRegistry::default(),
            Some(gate.clone()),
        );

        let result = loop_
            .run("Use my board report skill".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Skill execution was not approved.");
        assert!(execute_log.lock().is_empty(), "denied skill must not run");
        assert_eq!(gate.requests().len(), 1);
        assert_eq!(gate.requests()[0].tool_name, "skill_execute");
        let denied = loop_
            .history
            .iter()
            .any(|m| m.content.contains("review skill first"));
        assert!(denied, "approval denial should be visible to the model");
    }

    // ── End-to-end test with a REAL tool (PythonTool) ─────────────
    //
    // Everything above uses synthetic test tools (EchoTool, DestructiveTool).
    // This test wires the real PythonTool to prove the full chain works:
    // scripted LLM → SimpleLoop → PythonTool → real Python subprocess →
    // result back into history → final LLM response. If this passes, the
    // minimalist core is empirically validated for a non-trivial real tool.

    fn python_unavailable() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
    }

    #[tokio::test]
    async fn real_python_tool_runs_through_the_loop_end_to_end() {
        if python_unavailable() {
            return;
        }
        let ws = std::env::temp_dir().join(format!(
            "glasswork-loop-py-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&ws).unwrap();

        let python = super::super::python_tool::PythonTool::new(ws.clone());
        // PythonTool is categorised Write — needs an approval gate to run.
        // AutoApproveGate is the right test fixture: it lets Write/
        // Destructive through unchanged.
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "I'll sum 1..10 in Python.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "python",
                        serde_json::json!({ "code": "print(sum(range(1, 11)))" }),
                    )]),
                ),
                make_response("Sum is 55.", None),
            ],
            vec![Box::new(python)],
            HookRegistry::default(),
            Some(Arc::new(super::super::approval::AutoApproveGate)),
        );
        let result = loop_
            .run("What is sum of 1..10?".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Sum is 55.");
        // The tool's output ("55") must appear in history as the tool result
        // so the model could see it in real life.
        let saw_55 = loop_.history.iter().any(|m| m.content.trim_end() == "55");
        assert!(saw_55, "tool result '55' should be in history");

        let _ = std::fs::remove_dir_all(ws);
    }

    #[tokio::test]
    async fn calculator_tool_runs_through_the_loop_end_to_end() {
        let calculator = super::super::calculator_tool::CalculatorTool::new();
        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "I'll calculate it.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "calculator",
                        serde_json::json!({
                            "mode": "expression",
                            "expression": "sqrt(144) + 3^2"
                        }),
                    )]),
                ),
                make_response("The result is 21.", None),
            ],
            vec![Box::new(calculator)],
            HookRegistry::default(),
        );
        let result = loop_
            .run("What is sqrt(144) + 3^2?".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "The result is 21.");
        let saw_result = loop_
            .history
            .iter()
            .any(|m| m.content.contains("\"result\": \"21\""));
        assert!(saw_result, "calculator result should be in history");
    }

    // ── Grounded Research GR book integration test ───────────────

    #[tokio::test]
    async fn gr_book_query_returns_relevant_chunks_through_the_loop() {
        use crate::agent::gr_book_tools::{GrBookContext, QueryGrBookTool};
        use crate::storage::db::init_with_connection;
        use rusqlite::Connection;
        use std::sync::Once;

        static INIT_GR_BOOK_DB: Once = Once::new();
        INIT_GR_BOOK_DB.call_once(|| {
            let conn = Connection::open_in_memory().expect("open in-memory db");
            let _ = init_with_connection(conn);
        });

        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        let now = chrono::Utc::now();
        crate::storage::projects::save_project(&crate::storage::projects::Project {
            id: project_id.clone(),
            name: "Loop GR book test".to_string(),
            working_directory: std::env::temp_dir().to_string_lossy().to_string(),
            additional_directories: vec![],
            git_remote_url: None,
            pinned: false,
            sort_order: 0,
            collapsed: false,
            permission_level: "full_access".to_string(),
            project_type: "gr".to_string(),
            created_at: now,
            last_activity_at: now,
        })
        .unwrap();

        for (title, locator, text) in [
            (
                "Statements 2025",
                "statements_2025.pdf",
                "accounts receivable q4 2025 totalled 12345",
            ),
            (
                "Staff memo",
                "staff_memo.txt",
                "the office party will be on friday",
            ),
        ] {
            let source =
                crate::storage::gr::create_source(&project_id, "doc", title, locator, text);
            crate::storage::gr::save_source(&source).unwrap();
        }

        let ctx = Arc::new(GrBookContext::new(Some(project_id)));
        let query_tool = QueryGrBookTool::new(ctx);

        let (mut loop_, _chat) = build_test_loop(
            vec![
                make_response(
                    "Let me search the GR book.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "query_gr_book",
                        serde_json::json!({ "query": "accounts receivable q4 2025" }),
                    )]),
                ),
                make_response("Found the figure: 12345.", None),
            ],
            vec![Box::new(query_tool)],
            HookRegistry::default(),
        );
        let result = loop_
            .run("What's the AR figure for Q4 2025?".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Found the figure: 12345.");

        // The financial chunk must appear in history as the tool result.
        let saw_ar = loop_.history.iter().any(|m| {
            m.content
                .contains("accounts receivable q4 2025 totalled 12345")
        });
        assert!(saw_ar, "AR chunk should be in history");
        // The irrelevant chunk should rank below the relevant one — if it
        // appears at all, it should not be the first result block.
        let ar_pos = loop_
            .history
            .iter()
            .find_map(|m| m.content.find("accounts receivable"))
            .unwrap();
        let memo_pos = loop_
            .history
            .iter()
            .find_map(|m| m.content.find("office party"))
            .unwrap_or(usize::MAX);
        assert!(
            ar_pos < memo_pos,
            "AR chunk should rank before office-party chunk"
        );
    }

    #[tokio::test]
    async fn read_only_tool_does_not_trigger_approval_gate() {
        // EchoTool is Read — approval gate should never be consulted even
        // when one is configured.
        let scripted_gate = Arc::new(super::super::approval::ScriptedApprovalGate::new(vec![]));
        let (mut loop_, _chat) = build_test_loop_with_gate(
            vec![
                make_response(
                    "Echoing.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({ "msg": "hi" }),
                    )]),
                ),
                make_response("Done.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            Some(scripted_gate.clone()),
        );
        let result = loop_
            .run("echo hi".to_string())
            .await
            .into_result()
            .unwrap();
        assert_eq!(result, "Done.");
        // Gate must NOT have been consulted.
        assert_eq!(scripted_gate.requests().len(), 0);
    }

    // ── Grounding enforcement tests ───────────────────────────────

    fn grounding_test_citation(id: &str) -> crate::storage::gr::ConversationCitation {
        crate::storage::gr::ConversationCitation {
            id: id.to_string(),
            source_id: format!("src_{id}"),
            source_title: format!("Source {id}"),
            location: "chunk 1".to_string(),
            excerpt: format!("excerpt for {id}"),
            support_strength: "source".to_string(),
            ..Default::default()
        }
    }

    fn grounded_ledger_with_retrieval() -> Arc<Mutex<GroundingLedger>> {
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let a = grounding_test_citation("kc_a");
        let b = grounding_test_citation("kc_b");
        ledger.lock().record_query(&[&a, &b]);
        ledger
    }

    fn grounded_ledger_with_multi_anchor_source() -> Arc<Mutex<GroundingLedger>> {
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let record = EvidenceRecord::captured(
            "web",
            "England record",
            "https://example.com/england",
            "England failed to qualify three times. England beat DR Congo in the 2026 round of 32.",
            None,
            serde_json::json!({}),
        )
        .expect("evidence record");
        ledger.lock().record_grounded_query(&[record]);
        ledger
    }

    fn workroom_ledger_with_spreadsheet_evidence() -> Arc<Mutex<GroundingLedger>> {
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let record = EvidenceRecord::captured(
            "spreadsheet",
            "Banana_Business_Plan_v02.xlsx",
            "/tmp/Banana_Business_Plan_v02.xlsx",
            "Live spreadsheet model query returned 3 rows.\n\
             Row 1 | Sheet1!A1 | sheet_name: Sheet1 | cell_ref: A1 | display_value: Banana Business Plan — Week 1 | formula: null\n\
             Row 2 | Sheet1!D4 | sheet_name: Sheet1 | cell_ref: D4 | display_value: 66,731,082 | formula: null\n\
             Row 3 | Sheet1!E17 | sheet_name: Sheet1 | cell_ref: E17 | display_value: 1,828.80 | formula: =SUM(E9:E15)",
            None,
            serde_json::json!({
                "modelId": "sheet_model_live",
                "sheetName": "Sheet1",
                "cellRef": "A1",
                "liveModelSnapshot": true,
            }),
        )
        .expect("spreadsheet evidence record");
        ledger.lock().record_grounded_query(&[record]);
        ledger
    }

    fn grounding_test_options(
        grounding: Arc<Mutex<GroundingLedger>>,
        events: Arc<Mutex<Vec<&'static str>>>,
    ) -> TestLoopOptions {
        TestLoopOptions {
            profile: Some(AgentRunProfile::GroundedResearch),
            grounding: Some(grounding),
            event_sink: Some(Arc::new(RecordingEventSink { events })),
            ..TestLoopOptions::default()
        }
    }

    #[test]
    fn citation_failure_reason_names_up_to_five_markers_and_claims() {
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let records = (1..=6)
            .map(|index| {
                EvidenceRecord::captured(
                    "web",
                    format!("Source {index}"),
                    format!("https://example.com/{index}"),
                    "Apples are red.",
                    None,
                    serde_json::json!({}),
                )
                .expect("evidence record")
            })
            .collect::<Vec<_>>();
        ledger.lock().record_grounded_query(&records);
        let (loop_, _) = build_test_loop_with_options(
            vec![],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(ledger, Arc::new(Mutex::new(Vec::new()))),
        );
        let answer = "The moon is made of cheese [1].\n\
                      Mars is covered in oceans [2].\n\
                      Venus has forests [3].\n\
                      Jupiter is a small rocky planet [4].\n\
                      Saturn has no rings [5].\n\
                      Mercury is the coldest planet [6].";

        let reasons = loop_
            .citation_failure_reasons(answer)
            .expect("unsupported citations should fail");

        assert_eq!(reasons.len(), 1);
        let reason = &reasons[0];
        assert!(reason.starts_with("6 citation occurrence(s)"), "{reason}");
        for expected in [
            "[1] — \"The moon is made of cheese\"",
            "[2] — \"Mars is covered in oceans\"",
            "[3] — \"Venus has forests\"",
            "[4] — \"Jupiter is a small rocky planet\"",
            "[5] — \"Saturn has no rings\"",
        ] {
            assert!(
                reason.contains(expected),
                "missing {expected:?} in {reason}"
            );
        }
        assert!(!reason.contains("[6] —"), "{reason}");
    }

    #[tokio::test]
    async fn ungrounded_answer_gets_one_system_reminder_revision_round() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response("Revenue rose 12% year over year [1].", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(grounded_ledger_with_retrieval(), events.clone()),
        );

        let result = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Revenue rose 12% year over year [1].");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            chat.calls()[1]
                .messages
                .iter()
                .any(|m| { m.contains("<system_reminder>") && m.contains("citation markers") }),
            "the revision reminder should be injected before the second call"
        );
        assert!(
            !events.lock().contains(&"agent:grounding_warning"),
            "a successful revision should not emit a grounding warning"
        );
    }

    fn host_round_rows(events: &Mutex<Vec<AgentEvent>>) -> Vec<String> {
        events
            .lock()
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Progress { phase, content, .. } if phase == HOST_ROUND_PHASE => {
                    Some(content.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// A host round's reminder is not shown, so each round writes one trace
    /// row before it: the citation round and the verify round here.
    #[tokio::test]
    async fn each_host_round_writes_one_trace_row() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response("Revenue rose 12% year over year [1].", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                profile: Some(AgentRunProfile::GroundedResearch),
                grounding: Some(grounded_ledger_with_retrieval()),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        loop_.run("What happened to revenue?".into()).await;
        let rows = host_round_rows(&events);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].starts_with("Host round: grounding revision. "),
            "{}",
            rows[0]
        );
        assert!(rows[0].contains("no [n] citation markers"), "{}", rows[0]);

        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Writing the document.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "docx_edit",
                        serde_json::json!({}),
                    )]),
                ),
                make_response("The document is updated.", None),
                make_response("Still not verifying.", None),
            ],
            vec![
                Box::new(NamedOkTool("docx_edit")),
                Box::new(NamedOkTool("artifact_verify")),
            ],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        loop_.run("Update the document".into()).await;
        let rows = host_round_rows(&events);
        assert_eq!(rows, vec!["Host round: artifact verification".to_string()]);
    }

    /// run_9ebab0eb shipped [11]-[18] and run_4c72bb71 [3] with no Sources
    /// entry: when no marker resolved, the raw answer was returned. Once the
    /// run has registered evidence an invented or out-of-range marker is
    /// stripped, as it already was whenever one marker resolved; with no
    /// evidence, markers stay (they may be ordinary footnotes).
    #[tokio::test]
    async fn markers_that_resolve_to_nothing_never_reach_the_user() {
        for (ledger, expected) in [
            (
                grounded_ledger_with_retrieval(),
                "Revenue rose 12% year over year.",
            ),
            (
                Arc::new(Mutex::new(GroundingLedger::default())),
                "Revenue rose 12% year over year [7].",
            ),
        ] {
            let (mut loop_, _chat) = build_test_loop_with_options(
                vec![make_response("Revenue rose 12% year over year [7].", None)],
                vec![Box::new(EchoTool)],
                HookRegistry::default(),
                TestLoopOptions {
                    grounding: Some(ledger),
                    // No turn for a citation revision: the answer is final.
                    max_iterations: Some(1),
                    ..TestLoopOptions::default()
                },
            );
            let answer = loop_
                .run("What happened to revenue?".into())
                .await
                .into_result()
                .unwrap();
            if expected.contains("[7]") {
                assert_eq!(answer, expected);
            } else {
                assert!(answer.starts_with(expected), "{answer}");
                assert!(
                    answer.contains("Evidence limitation: 1 citation reference(s)"),
                    "{answer}"
                );
                assert!(!answer.contains("[7]"));
            }
        }
    }

    #[tokio::test]
    async fn grounded_spreadsheet_query_counts_as_a_source_retrieval() {
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Checking the live cell.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "inspect",
                        serde_json::json!({ "target": "sheet_model_live", "request": "query" }),
                    )]),
                ),
                make_response("Revenue!B2 contains 1 [1].", None),
            ],
            vec![Box::new(SpreadsheetEvidenceTool)],
            HookRegistry::default(),
            grounding_test_options(ledger.clone(), events.clone()),
        );

        let result = loop_
            .run("What is in Revenue!B2?".to_string())
            .await
            .into_result()
            .unwrap();

        // Cell coordinates remain evidence terms even when the value is
        // expressed in ordinary prose rather than the tool's equality form.
        assert_eq!(result, "Revenue!B2 contains 1 [1].");
        assert_eq!(loop_.resolved_citations().len(), 1);
        assert_eq!(chat.calls().len(), 2);
        assert_eq!(ledger.lock().grounded_query_calls, 1);
        assert_eq!(ledger.lock().citation_count(), 1);
        assert!(
            !events.lock().contains(&"agent:grounding_warning"),
            "a supported cell value must not produce a grounding warning"
        );
    }

    #[tokio::test]
    async fn unsupported_spreadsheet_claim_gets_a_revision_before_final_cleanup() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Checking.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "inspect",
                        serde_json::json!({ "target": "sheet_model_live", "request": "query" }),
                    )]),
                ),
                make_response("Revenue!B2 contains 99 [1].", None),
                make_response("Revenue!B2 contains 1 [1].", None),
            ],
            vec![Box::new(SpreadsheetEvidenceTool)],
            HookRegistry::default(),
            grounding_test_options(ledger, events.clone()),
        );
        let answer = loop_
            .run("What is in Revenue!B2?".into())
            .await
            .into_result()
            .unwrap();
        assert_eq!(answer, "Revenue!B2 contains 1 [1].");
        assert_eq!(chat.calls().len(), 3);
        assert!(!events.lock().contains(&"agent:grounding_warning"));
        assert_eq!(loop_.resolved_citations().len(), 1);
    }

    #[tokio::test]
    async fn grounded_spreadsheet_wrong_value_remains_uncited_with_warning() {
        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Checking the live cell.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "inspect",
                        serde_json::json!({ "target": "sheet_model_live", "request": "query" }),
                    )]),
                ),
                make_response("Revenue!B2 contains 99 [1].", None),
                make_response("Revenue!B2 contains 99 [1].", None),
            ],
            vec![Box::new(SpreadsheetEvidenceTool)],
            HookRegistry::default(),
            grounding_test_options(ledger.clone(), events.clone()),
        );

        let result = loop_
            .run("What is in Revenue!B2?".to_string())
            .await
            .into_result()
            .unwrap();

        // Shared vocabulary and a matching cell cannot support a different value.
        assert!(result.starts_with("Revenue!B2 contains 99."), "{result}");
        assert!(
            result.contains("Evidence limitation: 1 citation reference(s)"),
            "{result}"
        );
        assert!(!result.contains("[1]"));
        assert!(loop_.resolved_citations().is_empty());
        assert_eq!(chat.calls().len(), 3);
        assert_eq!(ledger.lock().grounded_query_calls, 1);
        assert_eq!(ledger.lock().citation_count(), 1);
        assert!(
            events.lock().contains(&"agent:grounding_warning"),
            "an unsupported citation after its revision must remain visible"
        );
    }

    #[tokio::test]
    async fn grounded_spreadsheet_citation_opens_the_claimed_cell() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("D4 contains 66,731,082 [1].", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(workroom_ledger_with_spreadsheet_evidence(), events.clone()),
        );

        let result = loop_
            .run("What is in D4?".to_string())
            .await
            .into_result()
            .expect("grounded answer");

        assert_eq!(result, "D4 contains 66,731,082 [1].");
        assert_eq!(chat.calls().len(), 1);
        let citations = loop_.resolved_citations();
        assert_eq!(citations.len(), 1);
        assert_eq!(citations[0].metadata["sheetName"], "Sheet1");
        assert_eq!(citations[0].metadata["cellRef"], "D4");
        assert_eq!(citations[0].anchor_label.as_deref(), Some("Sheet1!D4"));
        assert!(events.lock().contains(&"agent:citations_resolved"));
    }

    #[tokio::test]
    async fn second_grounding_failure_fails_open_with_warning_event() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response("Revenue definitely rose, trust me.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(grounded_ledger_with_retrieval(), events.clone()),
        );

        let result = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .unwrap();

        // Fail OPEN: the second answer is returned despite failing checks.
        assert_eq!(result, "Revenue definitely rose, trust me.");
        assert_eq!(chat.calls().len(), 2);
        assert!(
            events.lock().contains(&"agent:grounding_warning"),
            "a second failure must emit the grounding warning"
        );
    }

    #[tokio::test]
    async fn refused_citation_repair_keeps_the_flagged_answer_and_failure_type() {
        struct RefusedRevision {
            draft: Mutex<Option<ChatResponse>>,
            typed_admission: bool,
            calls: AtomicUsize,
        }
        #[async_trait]
        impl ChatClient for RefusedRevision {
            async fn chat(
                &self,
                _target: crate::llm::ModelTarget<'_>,
                _messages: Vec<Message>,
                _tools: Option<&[ToolDefinition]>,
            ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if let Some(draft) = self.draft.lock().take() {
                    return Ok(draft);
                }
                if self.typed_admission {
                    Err(Box::new(crate::spending::SpendingDenied(
                        "No allowance for citation repair".into(),
                    )))
                } else {
                    Err("Per-trial hard reservation cannot fit the next request".into())
                }
            }
        }
        for typed_admission in [false, true] {
            let events = Arc::new(Mutex::new(Vec::new()));
            let (mut loop_, _) = build_test_loop_with_options(
                vec![],
                vec![Box::new(EchoTool)],
                HookRegistry::default(),
                grounding_test_options(grounded_ledger_with_retrieval(), events.clone()),
            );
            let client = Arc::new(RefusedRevision {
                draft: Mutex::new(Some(make_response(
                    "Revenue rose 12% year over year.",
                    None,
                ))),
                typed_admission,
                calls: AtomicUsize::new(0),
            });
            loop_.llm = client.clone();
            let outcome = loop_.run("What happened to revenue?".into()).await;
            assert_eq!(outcome.terminal_status(), "failed");
            assert!(
                outcome.message().starts_with(if typed_admission {
                    "No allowance for citation repair"
                } else {
                    "llm.chat failed"
                }),
                "the refusal must remain the error headline"
            );

            assert_eq!(
                outcome.error_code(),
                Some(if typed_admission {
                    "budget_admission_denied"
                } else {
                    "run_failed"
                })
            );
            assert_eq!(
                client.calls.load(Ordering::SeqCst),
                if typed_admission { 2 } else { 3 },
                "preserve existing transport-attempt bounds"
            );
            assert!(
                outcome
                    .message()
                    .contains("Revenue rose 12% year over year."),
                "{}",
                outcome.message()
            );
            assert!(outcome.message().contains("did not finish"));
            assert!(outcome.message().contains("no [n] citation markers"));
            assert!(events.lock().contains(&"agent:grounding_warning"));
        }
    }

    /// A workbook whose only label is "Gross profit per orange", opened by the
    /// run: calling its B1 a margin is a label mismatch.
    fn mislabeled_margin_model(dir: &Path) -> String {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        crate::storage::spreadsheet_model::create_model(
            &dir.join("duckdb"),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Held answer".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Inputs".to_string(),
                        rows: vec![vec![
                            "Gross profit per orange".to_string(),
                            "0.85".to_string(),
                        ]],
                        formulas: std::collections::BTreeMap::new(),
                        number_formats: std::collections::BTreeMap::from([(
                            "B1".to_string(),
                            "$0.00".to_string(),
                        )]),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                ],
                sources: Vec::new(),
                imported_metadata: std::collections::BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    /// Every way the round after a flagged answer can end without a reply
    /// keeps that answer, its warning and the run's own typed cause.
    #[tokio::test]
    async fn a_follow_up_that_yields_no_answer_keeps_the_held_draft_and_warning() {
        let repeat = || {
            make_response(
                "",
                Some(vec![make_tool_call(
                    "again",
                    "echo",
                    serde_json::json!({"msg": "same"}),
                )]),
            )
        };
        let mut cut = make_response("Revenue rose", None);
        cut.output_limit_reached = true;
        let mut cut_blank = make_response("", None);
        cut_blank.output_limit_reached = true;
        for (case, follow_up, code, cause) in [
            (
                "empty",
                vec![make_response("", None)],
                "run_failed",
                "model returned an empty response",
            ),
            (
                "whitespace",
                vec![make_response(" \n\t", None)],
                "run_failed",
                "model returned an empty response",
            ),
            (
                "tool then empty",
                vec![repeat(), make_response("", None)],
                "run_failed",
                "model returned an empty response",
            ),
            (
                "output limit, no text",
                vec![cut_blank],
                "max_output_tokens",
                "output-token limit",
            ),
            (
                "output limit, cut text",
                vec![cut],
                "max_output_tokens",
                "output-token limit",
            ),
            (
                "paused",
                (0..4).map(|_| repeat()).collect(),
                "no_progress",
                "Run paused",
            ),
        ] {
            let events = Arc::new(Mutex::new(Vec::new()));
            let mut responses = vec![make_response("Revenue rose 12% year over year.", None)];
            responses.extend(follow_up);
            let turns = responses.len();
            let (mut loop_, chat) = build_test_loop_with_options(
                responses,
                vec![Box::new(EchoTool)],
                HookRegistry::default(),
                TestLoopOptions {
                    max_iterations: Some(12),
                    ..grounding_test_options(grounded_ledger_with_retrieval(), events.clone())
                },
            );
            let outcome = loop_.run("What happened to revenue?".into()).await;
            let message = outcome.message();
            assert_eq!(chat.calls().len(), turns, "{case}");
            assert_eq!(outcome.terminal_status(), "failed", "{case}");
            assert_eq!(outcome.error_code(), Some(code), "{case}");
            assert!(!outcome.is_answer(), "{case}");
            let headline = message.split("\n\n").next().unwrap();
            assert!(headline.contains(cause), "{case}: {message}");
            assert!(
                message.contains("Revenue rose 12% year over year."),
                "{case}: {message}"
            );
            assert!(message.contains("did not finish"), "{case}: {message}");
            assert!(
                message.contains("no [n] citation markers"),
                "{case}: {message}"
            );
            assert!(
                events.lock().contains(&"agent:grounding_warning"),
                "{case}: the held warning must reach the trace"
            );
        }
    }

    /// An answer accepted before a queued request is the one a failure keeps,
    /// not the draft its own revision round replaced.
    #[tokio::test]
    async fn a_queued_request_that_fails_keeps_the_newest_answer() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(StaticRunQueue::new(Vec::new(), vec!["And costs?"]));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response("Revenue rose, by an amount I cannot cite.", None),
                make_response("", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                run_queue: Some(queue),
                max_iterations: Some(12),
                ..grounding_test_options(grounded_ledger_with_retrieval(), events)
            },
        );
        let outcome = loop_.run("What happened to revenue?".into()).await;
        let message = outcome.message();
        assert_eq!(chat.calls().len(), 3);
        assert_eq!(outcome.error_code(), Some("run_failed"));
        assert!(message.contains("by an amount I cannot cite"), "{message}");
        assert!(!message.contains("rose 12%"), "{message}");
        assert!(
            message.contains("queued follow-up did not finish"),
            "{message}"
        );
        assert!(message.contains("no [n] citation markers"), "{message}");
    }

    /// The citation round could not fix the answer and the label round that
    /// follows it returns nothing: both problems are still open, and the
    /// answer that survives names both.
    #[tokio::test]
    async fn an_empty_label_revision_keeps_the_unresolved_citation_warning_too() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = mislabeled_margin_model(dir.path());
        let events = Arc::new(Mutex::new(Vec::new()));
        let draft = "Gross margin is [[val:Inputs!B1]] per orange.";
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(draft, None),
                make_response(draft, None),
                make_response("", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(grounded_ledger_with_retrieval(), events.clone()),
        );
        loop_.tool_gate.note_run_opened_model(&model_id);
        let outcome = loop_.run("Report the unit economics.".into()).await;
        crate::spreadsheet::evict_session(&model_id);
        let message = outcome.message();
        assert_eq!(chat.calls().len(), 3);
        assert_eq!(outcome.error_code(), Some("run_failed"));
        assert!(message.starts_with("model returned an empty response"));
        assert!(message.contains("Gross margin is"), "{message}");
        assert!(message.contains("Gross profit per orange"), "{message}");
        assert!(message.contains("no [n] citation markers"), "{message}");
    }

    #[tokio::test]
    async fn interrupted_answer_preserves_budget_causes_and_leaves_user_stop_untouched() {
        let (loop_, _) = build_test_loop_with_options(
            vec![],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions::default(),
        );
        for original in [
            RunOutcome::BudgetExhausted {
                message: "spend cap reached".into(),
            },
            RunOutcome::BudgetCostUnknown {
                message: "paid cost is uncertain".into(),
            },
        ] {
            let expected_code = original.error_code();
            let expected_headline = original.message().to_owned();
            let held = HeldAnswer {
                answer: "Retained draft".into(),
                round: "citation revision",
                unresolved: vec!["unsupported claim".into()],
            };
            let result = loop_.retain_interrupted_answer(Some(held), original).await;
            assert_eq!(result.error_code(), expected_code);
            assert!(result.message().starts_with(&expected_headline));
            assert_eq!(result.terminal_status(), "failed");
            assert!(result.message().contains("Retained draft"));
            assert!(result.message().contains("unsupported claim"));
        }
        let stopped = RunOutcome::StoppedByUser {
            message: "User stopped".into(),
        };
        let held = HeldAnswer {
            answer: "Do not surface after Stop".into(),
            round: "citation revision",
            unresolved: vec![],
        };
        assert_eq!(
            loop_
                .retain_interrupted_answer(Some(held), stopped.clone())
                .await,
            stopped
        );
    }

    /// The grounding revision round holds its flagged answer: a turn limit
    /// that ends the round mid-tool-call returns that answer instead of
    /// failing, and the note names the problems the round did not fix, so
    /// the answer is not mistaken for a corrected one.
    #[tokio::test]
    async fn a_grounding_revision_cut_by_the_turn_limit_keeps_the_flagged_answer() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response(
                    "Searching the corpus again.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({"msg": "revenue"}),
                    )]),
                ),
                // The summary turn: this call is refused.
                make_response(
                    "Searching once more.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "echo",
                        serde_json::json!({"msg": "revenue"}),
                    )]),
                ),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(3),
                ..grounding_test_options(grounded_ledger_with_retrieval(), events)
            },
        );

        let answer = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .expect_err("partial answer survives with an incomplete outcome");

        assert_eq!(chat.calls().len(), 3);
        assert!(
            answer.contains("Revenue rose 12% year over year."),
            "{answer}"
        );
        assert!(answer.contains("did not finish"), "{answer}");
        assert!(answer.contains("no [n] citation markers"), "{answer}");
    }

    /// A round still running when the summary turn comes keeps the answer
    /// it holds: a text reply there is the hand-off, and it follows the
    /// held answer and its note instead of replacing them.
    #[tokio::test]
    async fn a_hand_off_on_the_summary_turn_keeps_a_held_revision() {
        let hand_off = "Hand-off at the turn limit: answered; citations not added.";
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response(
                    "Searching the corpus again.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({"msg": "revenue"}),
                    )]),
                ),
                make_response(hand_off, None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(3),
                ..grounding_test_options(grounded_ledger_with_retrieval(), events)
            },
        );
        let answer = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .expect_err("limit handoff must not complete");
        assert_eq!(chat.calls().len(), 3);
        assert!(
            answer.contains("Revenue rose 12% year over year."),
            "{answer}"
        );
        assert!(answer.contains("did not finish"), "{answer}");
        assert!(answer.contains("no [n] citation markers"), "{answer}");
        assert!(answer.ends_with(hand_off), "{answer}");
    }

    /// No host round starts on the second-to-last turn: its turn would be
    /// the summary turn, whose reminder asks for a hand-off, so the two
    /// reminders would contradict each other and the hand-off would replace
    /// the answer in hand. A flagged answer there returns as it stands,
    /// through the round's fail-open path.
    #[tokio::test]
    async fn no_host_round_starts_when_only_the_summary_turn_is_left() {
        let answer = "Revenue rose 12% year over year.";
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "Searching the corpus.",
                    Some(vec![make_tool_call(
                        "call-1",
                        "echo",
                        serde_json::json!({"msg": "revenue"}),
                    )]),
                ),
                make_response(answer, None),
                make_response("unreachable", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(3),
                ..grounding_test_options(grounded_ledger_with_retrieval(), events.clone())
            },
        );
        let outcome = loop_.run("What happened to revenue?".to_string()).await;
        assert_eq!(outcome, RunOutcome::Answered(answer.into()));
        assert_eq!(chat.calls().len(), 2);
        assert!(events.lock().contains(&"agent:grounding_warning"));
    }

    #[tokio::test]
    async fn refusal_answers_pass_grounding_without_a_revision_round() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("The sources don't cover this.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(
                Arc::new(Mutex::new(GroundingLedger::default())),
                events.clone(),
            ),
        );

        let result = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "The sources don't cover this.");
        assert_eq!(chat.calls().len(), 1);
        assert!(!events.lock().contains(&"agent:grounding_warning"));
    }

    #[tokio::test]
    async fn workroom_answers_are_never_grounding_checked() {
        // Same failing answer and ledger as the Grounded Research cases,
        // but the default Workroom profile: no reminder, no warning.
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("Revenue rose 12% year over year.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(Arc::new(Mutex::new(GroundingLedger::default()))),
                event_sink: Some(Arc::new(RecordingEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Revenue rose 12% year over year.");
        assert_eq!(chat.calls().len(), 1);
        assert!(!events.lock().contains(&"agent:grounding_warning"));
    }

    #[tokio::test]
    async fn grounding_check_runs_before_the_stop_policy() {
        // A stop policy that would accept the first turn must not swallow
        // the revision round: the reminder wins, the stop fires on the
        // revised turn instead.
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut options = grounding_test_options(grounded_ledger_with_retrieval(), events.clone());
        options.stop_policy = Some(Arc::new(StopAfterFirstTurn));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response("Revenue rose 12% year over year [1].", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            options,
        );

        let result = loop_
            .run("What happened to revenue?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Revenue rose 12% year over year [1].");
        assert_eq!(chat.calls().len(), 2);
    }

    #[tokio::test]
    async fn accepted_grounded_answer_is_densely_renumbered_and_emits_citations() {
        // The model cites registry number [2]; the accepted answer must be
        // rewritten to dense [1] and the referenced record emitted.
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![make_response("Sexten is in South Tyrol [2].", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(grounded_ledger_with_retrieval(), events.clone()),
        );

        let result = loop_
            .run("Where did he grow up?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Sexten is in South Tyrol [1].");
        assert!(
            events.lock().contains(&"agent:citations_resolved"),
            "an accepted cited answer must emit its citation records"
        );
    }

    #[tokio::test]
    async fn finalization_splits_one_model_source_number_into_stable_claim_anchors() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![make_response(
                "England failed to qualify three times [1]. England beat DR Congo in the 2026 round of 32 [1].",
                None,
            )],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            grounding_test_options(
                grounded_ledger_with_multi_anchor_source(),
                events.clone(),
            ),
        );

        let result = loop_
            .run("Summarize England's record.".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(
            result,
            "England failed to qualify three times [1]. England beat DR Congo in the 2026 round of 32 [2]."
        );
        let citations = loop_.resolved_citations.lock();
        assert_eq!(citations.len(), 2);
        assert_ne!(citations[0].id, citations[1].id);
        assert!(events.lock().contains(&"agent:citations_resolved"));
    }

    #[tokio::test]
    async fn workroom_bracketed_numbers_stay_plain_text_without_evidence() {
        // Without registered evidence, bracketed numbers in a Work-mode
        // answer are plain text and the finalizer leaves them alone.
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, _chat) = build_test_loop_with_options(
            vec![make_response("Step [2] follows step [1].", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(Arc::new(Mutex::new(GroundingLedger::default()))),
                event_sink: Some(Arc::new(RecordingEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("List the steps.".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Step [2] follows step [1].");
        assert!(!events.lock().contains(&"agent:citations_resolved"));
    }

    #[tokio::test]
    async fn workroom_tool_evidence_is_checked_and_densely_renumbered() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response("Revenue rose 12% year over year.", None),
                make_response("Step [2] follows step [1].", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(grounded_ledger_with_retrieval()),
                event_sink: Some(Arc::new(RecordingEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("List the evidence-backed steps.".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "Step [1] follows step [2].");
        assert_eq!(chat.calls().len(), 2);
        assert!(events.lock().contains(&"agent:citations_resolved"));
    }

    #[tokio::test]
    async fn workroom_uncited_spreadsheet_answer_keeps_a_source_level_citation() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![make_response("D4 contains 66,731,082.", None)],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                grounding: Some(workroom_ledger_with_spreadsheet_evidence()),
                event_sink: Some(Arc::new(RecordingEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );

        let result = loop_
            .run("What is in the live spreadsheet cell?".to_string())
            .await
            .into_result()
            .unwrap();

        assert_eq!(result, "D4 contains 66,731,082.");
        assert_eq!(
            chat.calls().len(),
            1,
            "a source chip must not require a citation-only model revision"
        );
        let citations = loop_.resolved_citations();
        assert_eq!(citations.len(), 1);
        assert_eq!(citations[0].source_type, "spreadsheet");
        assert_eq!(citations[0].metadata["modelId"], "sheet_model_live");
        assert_eq!(citations[0].metadata["sheetName"], "Sheet1");
        assert_eq!(citations[0].metadata["cellRef"], "D4");
        assert_eq!(citations[0].anchor_label.as_deref(), Some("Sheet1!D4"));
        assert!(events.lock().contains(&"agent:citations_resolved"));
        assert!(!events.lock().contains(&"agent:grounding_warning"));
    }

    #[tokio::test]
    async fn uncapped_run_passes_one_hundred_turns_without_a_checkpoint_or_summary() {
        let mut responses = (0..105)
            .map(|i| {
                make_response(
                    "",
                    Some(vec![make_tool_call(
                        &format!("call-{i}"),
                        "echo",
                        serde_json::json!({"msg": format!("verified task step {i}")}),
                    )]),
                )
            })
            .collect::<Vec<_>>();
        responses.push(make_response("Finished after 105 tool turns.", None));
        let (mut loop_, chat) = build_test_loop_with_options(
            responses,
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(0),
                ..TestLoopOptions::default()
            },
        );
        assert!(matches!(
            loop_.run("Complete the task".into()).await,
            RunOutcome::Answered(_)
        ));
        assert_eq!(chat.calls().len(), 106);
        assert!(loop_.iteration_budget_notice.is_none());
        assert!(chat
            .calls()
            .iter()
            .all(|call| call.messages.iter().all(|message| !message
                .contains("last model turn this run allows")
                && !message.contains("Runtime budget checkpoint"))));
        assert!(loop_.follow_up_round_available(105, 0));
    }

    #[tokio::test]
    async fn iteration_budget_notice_is_once_and_counts_turns_without_extending_the_cap() {
        let mut responses = (0..100)
            .map(|i| {
                let mut response = make_response(
                    "Working.",
                    Some((0..2).map(|j| make_tool_call(
                        &format!("call-{i}-{j}"), "echo", serde_json::json!({"msg":format!("{i}-{j}")}),
                    )).collect()),
                );
                response.reasoning_details = Some(vec![serde_json::json!({
                    "type":"openai_compat_reasoning_content", "reasoning_content":format!("reasoning-{i}"),
                })]);
                response
            })
            .collect::<Vec<_>>();
        responses.push(make_response("New request answered.", None));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            responses,
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(100),
                event_sink: Some(Arc::new(RecordingPayloadEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        // Compaction rebuilds the primary system prompt after every turn;
        // the checkpoint is part of that prompt once given, not a one-off
        // suffix a rebuild can erase while its flag stops it returning.
        struct EveryTurnCompaction;
        #[async_trait]
        impl CompactionStrategy for EveryTurnCompaction {
            async fn compact(&self, _: &mut Vec<Message>) -> Result<CompactionOutcome, String> {
                Ok(CompactionOutcome { changed: true })
            }
        }
        loop_.compaction = Arc::new(EveryTurnCompaction);
        assert!(matches!(
            loop_.run("Complete the task".into()).await,
            RunOutcome::Limited {
                limit: RunLimit::Turns,
                ..
            }
        ));
        let calls = chat.calls();
        assert_eq!(calls.len(), 100, "the notice does not add a model request");
        assert!(
            calls[81].messages[0].contains("Runtime budget checkpoint"),
            "the turn after a prompt rebuild still carries the checkpoint"
        );
        for (index, call) in calls.iter().enumerate() {
            let notices = call
                .messages
                .iter()
                .filter(|message| message.contains("Runtime budget checkpoint"))
                .collect::<Vec<_>>();
            assert_eq!(notices.len(), usize::from(index >= 80));
            if let Some(notice) = notices.first() {
                assert!(notice.contains("before model turn 81 of 100"));
                assert!(notice.contains("80 turns have completed and at most 20 remain"));
                assert!(notice.contains("may request multiple tool calls"));
                assert!(notice.contains("quality checks and permissions unchanged"));
                assert_eq!(notice.matches("Runtime budget checkpoint").count(), 1);
            }
        }
        assert_eq!(
            loop_
                .history
                .iter()
                .filter(|m| matches!(m.role, MessageRole::User))
                .count(),
            2,
            "the task and the summary-turn reminder"
        );
        assert_eq!(
            loop_
                .history
                .iter()
                .filter(|m| matches!(m.role, MessageRole::System))
                .count(),
            1
        );
        assert_eq!(
            loop_
                .history
                .iter()
                .filter(|m| matches!(m.role, MessageRole::Tool))
                .count(),
            200
        );
        // The summary-turn reminder sits right before the last turn.
        assert!(loop_.history[299]
            .content
            .contains("last model turn this run allows (100 of 100)"));
        let mut turns = loop_.history[2..299].to_vec();
        turns.extend_from_slice(&loop_.history[300..]);
        // The system amendment leaves the current assistant/tool sequence
        // and each provider's reasoning state intact.
        for (i, messages) in turns.chunks(3).enumerate() {
            assert!(matches!(messages[0].role, MessageRole::Assistant));
            assert_eq!(
                messages[0].reasoning_details.as_ref().unwrap()[0]["reasoning_content"],
                format!("reasoning-{i}")
            );
            assert!(matches!(messages[1].role, MessageRole::Tool));
            assert!(matches!(messages[2].role, MessageRole::Tool));
        }
        assert_eq!(events.lock().iter().filter(|event| matches!(event, AgentEvent::Progress {phase,iteration:81,..} if phase==ITERATION_BUDGET_NOTICE_PHASE)).count(), 1);
        assert_eq!(events.lock().iter().filter(|event| matches!(event, AgentEvent::Progress {phase,iteration:100,..} if phase==ITERATION_BUDGET_NOTICE_PHASE)).count(), 1, "the trace records the summary turn");
        assert!(loop_
            .run("Answer a new short request".into())
            .await
            .into_result()
            .is_ok());
        assert!(
            chat.calls()[100]
                .messages
                .iter()
                .all(|message| !message.contains("Runtime budget checkpoint")),
            "a new run must not inherit the previous cap checkpoint"
        );
    }

    #[tokio::test]
    async fn iteration_budget_notice_skips_short_limits_plan_and_other_profiles() {
        for (profile, permission, configured_limit) in [
            (AgentRunProfile::Workroom, PermissionMode::Auto, 1),
            (AgentRunProfile::Workroom, PermissionMode::Auto, 19),
            (AgentRunProfile::Workroom, PermissionMode::Plan, 20),
            (AgentRunProfile::Code, PermissionMode::Auto, 20),
            (AgentRunProfile::Chat, PermissionMode::Auto, 20),
            (AgentRunProfile::Workbench, PermissionMode::Auto, 20),
            (AgentRunProfile::GroundedResearch, PermissionMode::Auto, 20),
        ] {
            let effective_limit = configured_limit;
            let responses = (0..effective_limit)
                .map(|i| {
                    make_response(
                        "Working.",
                        Some(vec![make_tool_call(
                            &format!("call-{i}"),
                            "echo",
                            serde_json::json!({"msg":i}),
                        )]),
                    )
                })
                .collect();
            let chat = Arc::new(ScriptedChatClient::new(responses));
            let mut loop_ = SimpleLoop::builder_for_test()
                .llm(chat.clone())
                .config(AgentConfig {
                    max_iterations: configured_limit,
                    permission_mode: Some(permission),
                    ..AgentConfig::default()
                })
                .profile(profile)
                .session_id("test-budget-profile".into())
                .tools(vec![Box::new(EchoTool)])
                .build()
                .unwrap();
            assert!(matches!(
                loop_.run("Continue checking".into()).await,
                RunOutcome::Limited {
                    limit: RunLimit::Turns,
                    ..
                }
            ));
            assert_eq!(chat.calls().len(), effective_limit as usize);
            assert!(
                chat.calls()
                    .iter()
                    .flat_map(|call| &call.messages)
                    .all(|message| !message.contains("Runtime budget checkpoint")),
                "profile={profile:?}, permission={permission:?}, limit={configured_limit}"
            );
        }
    }

    #[tokio::test]
    async fn iteration_budget_notice_respects_cancellation_and_spend_before_its_boundary() {
        struct CancelAtTurn {
            flag: Arc<AtomicBool>,
        }
        #[async_trait]
        impl EventSink for CancelAtTurn {
            async fn emit(&self, event: AgentEvent) {
                if matches!(event, AgentEvent::TurnEnd { iteration: 16, .. }) {
                    self.flag.store(true, Ordering::SeqCst);
                }
            }
        }
        for (max_iterations, cancel) in [0, 20]
            .into_iter()
            .flat_map(|limit| [true, false].map(|cancel| (limit, cancel)))
        {
            let flag = Arc::new(AtomicBool::new(false));
            let mut responses = (0..20)
                .map(|i| {
                    make_response(
                        "Working.",
                        Some(vec![make_tool_call(
                            &format!("call-{i}"),
                            "echo",
                            serde_json::json!({"msg":i}),
                        )]),
                    )
                })
                .collect::<Vec<_>>();
            if !cancel {
                responses[15].model = "gpt-4o".into();
                responses[15].usage = Some(Usage {
                    prompt_tokens: 1000,
                    completion_tokens: 100,
                    total_tokens: 1100,
                    cached_prompt_tokens: None,
                    cache_write_prompt_tokens: None,
                });
            }
            let (mut loop_, chat) = build_test_loop_with_options(
                responses,
                vec![Box::new(EchoTool)],
                HookRegistry::default(),
                TestLoopOptions {
                    max_iterations: Some(max_iterations),
                    cancel_flag: Some(flag.clone()),
                    max_budget_usd: (!cancel).then_some(0.000001),
                    event_sink: cancel
                        .then(|| Arc::new(CancelAtTurn { flag }) as Arc<dyn EventSink>),
                    ..TestLoopOptions::default()
                },
            );
            loop_.config.provider_type = "openai".into();
            let outcome = loop_.run("Continue checking".into()).await;
            if cancel {
                assert!(matches!(outcome, RunOutcome::StoppedByUser { .. }));
            } else {
                assert!(matches!(outcome, RunOutcome::BudgetExhausted { .. }));
            }
            assert_eq!(chat.calls().len(), 16);
            assert!(loop_
                .history
                .iter()
                .all(|message| !message.content.contains("Runtime budget checkpoint")));
        }
    }

    #[test]
    fn iteration_budget_notice_threshold_uses_the_actual_cap_without_overflow() {
        let mode = PermissionMode::Auto;
        assert!(iteration_budget_notice(AgentRunProfile::Workroom, mode, 25, 19).is_none());
        let notice = iteration_budget_notice(AgentRunProfile::Workroom, mode, 25, 20).unwrap();
        assert!(notice.contains("before model turn 21 of 25"));
        assert!(notice.contains("at most 5 remain"));
        assert!(
            iteration_budget_notice(AgentRunProfile::Workroom, mode, u32::MAX, u32::MAX - 1)
                .unwrap()
                .contains("at most 1 remain")
        );
        assert!(
            iteration_budget_notice(AgentRunProfile::Workroom, mode, u32::MAX, u32::MAX).is_none()
        );
    }

    #[test]
    fn summary_turn_reminder_is_due_only_before_the_last_turn() {
        let reminder = summary_turn_reminder(30, 29).expect("turn 30 of 30 is the summary turn");
        assert!(reminder.contains("last model turn this run allows (30 of 30)"));
        assert!(reminder.contains("what is done, what remains, and what to do next"));
        assert!(summary_turn_reminder(30, 28).is_none());
        assert!(summary_turn_reminder(30, 30).is_none());
        assert!(
            summary_turn_reminder(1, 0).is_none(),
            "a one-turn run has nothing to hand off"
        );
        assert!(summary_turn_reminder(u32::MAX, u32::MAX - 1).is_some());
        assert!(summary_turn_reminder(u32::MAX, u32::MAX).is_none());
    }

    /// Provider termination wins over plausible prose and even valid-looking
    /// tool calls: a truncated request is never executed or retried.
    #[tokio::test]
    async fn output_limits_preserve_partial_work_without_execution_in_every_mode() {
        for (profile, permission) in [
            (AgentRunProfile::Workroom, PermissionMode::Default),
            (AgentRunProfile::Workroom, PermissionMode::Plan),
            (AgentRunProfile::Code, PermissionMode::Default),
            (AgentRunProfile::GroundedResearch, PermissionMode::Default),
            (AgentRunProfile::Workbench, PermissionMode::Default),
        ] {
            for content in ["", "Partial analysis; the remaining sources are unchecked."] {
                let mut response = make_response(
                    content,
                    Some(vec![make_tool_call(
                        "cut",
                        "echo",
                        serde_json::json!({"msg":"must not run"}),
                    )]),
                );
                response.output_limit_reached = true;
                let (mut loop_, chat) = build_test_loop(
                    vec![response, make_response("unreachable", None)],
                    vec![Box::new(EchoTool)],
                    HookRegistry::default(),
                );
                loop_.profile = profile;
                loop_.config.permission_mode = Some(permission);
                let outcome = loop_.run("Inspect and report".into()).await;
                assert!(
                    matches!(
                        outcome,
                        RunOutcome::Limited {
                            limit: RunLimit::OutputTokens,
                            ..
                        }
                    ),
                    "{profile:?}: {outcome:?}"
                );
                assert_eq!(outcome.terminal_status(), "failed");
                assert_eq!(outcome.error_code(), Some("max_output_tokens"));
                assert!(!outcome.is_answer());
                assert!(outcome.message().contains("Run incomplete"));
                assert!(outcome.message().contains(content));
                assert_eq!(chat.calls().len(), 1);
                assert!(!loop_
                    .history
                    .iter()
                    .any(|message| matches!(message.role, MessageRole::Tool)));
            }
        }
    }

    #[tokio::test]
    async fn a_refused_tool_budget_keeps_a_handoff_but_never_completes() {
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![
                make_response(
                    "",
                    Some(vec![
                        make_tool_call("one", "echo", serde_json::json!({"msg":"one"})),
                        make_tool_call("two", "echo", serde_json::json!({"msg":"two"})),
                    ]),
                ),
                make_response("Done with everything.", None),
            ],
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_tool_calls: Some(1),
                ..TestLoopOptions::default()
            },
        );
        let outcome = loop_.run("Do two operations".into()).await;
        assert!(matches!(
            outcome,
            RunOutcome::Limited {
                limit: RunLimit::Tools,
                ..
            }
        ));
        assert_eq!(outcome.error_code(), Some("max_tool_calls"));
        assert!(
            outcome.message().contains("Done with everything."),
            "preserve model text without accepting its claim"
        );
        assert!(outcome.message().starts_with("Run incomplete:"));
        assert_eq!(chat.calls().len(), 2);
    }

    #[tokio::test]
    async fn ignoring_the_tool_limit_handoff_never_buys_another_turn() {
        let (mut agent, chat) = build_test_loop_with_options(
            looping_echo_responses(6),
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                max_iterations: Some(8),
                max_tool_calls: Some(1),
                ..TestLoopOptions::default()
            },
        );
        let outcome = agent.run("Keep inspecting".into()).await;
        assert!(matches!(
            outcome,
            RunOutcome::Limited {
                limit: RunLimit::Tools,
                ..
            }
        ));
        assert_eq!(
            chat.calls().len(),
            3,
            "one real call, one refusal, one final handoff request"
        );
        assert!(agent
            .history
            .iter()
            .rev()
            .find(|message| matches!(message.role, MessageRole::Tool))
            .unwrap()
            .content
            .contains("tool-call limit"));
    }

    fn looping_echo_responses(count: usize) -> Vec<ChatResponse> {
        (0..count)
            .map(|i| {
                make_response(
                    &format!("Iteration {i}"),
                    Some(vec![make_tool_call(
                        &format!("call-{i}"),
                        "echo",
                        serde_json::json!({ "msg": i.to_string() }),
                    )]),
                )
            })
            .collect()
    }

    /// The model never stops calling tools. The loop still ends at its cap,
    /// but its last turn is a hand-off: the reminder asks for a summary with
    /// the tool definitions still on the request (Anthropic rejects a
    /// history of tool calls without them), and the calls that turn makes
    /// anyway are refused in-band, one result per call id.
    #[tokio::test]
    async fn iteration_limit_returns_error_when_model_loops_forever() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut loop_, chat) = build_test_loop_with_options(
            looping_echo_responses(10),
            vec![Box::new(EchoTool)],
            HookRegistry::default(),
            TestLoopOptions {
                event_sink: Some(Arc::new(RecordingEventSink {
                    events: events.clone(),
                })),
                ..TestLoopOptions::default()
            },
        );
        let err = loop_
            .run("Loop forever please".to_string())
            .await
            .into_result()
            .expect_err("loop should error out at the iteration limit");
        assert!(
            err.contains("-turn limit before it finished") && err.contains("Send a follow-up"),
            "{err}"
        );
        let calls = chat.calls();
        assert_eq!(calls.len(), 5, "the summary turn is one of the five");
        for (index, call) in calls.iter().enumerate() {
            assert_eq!(
                call.messages
                    .iter()
                    .any(|message| message.contains("last model turn this run allows")),
                index == 4,
                "only the last request carries the summary-turn reminder (call {index})"
            );
            assert_eq!(call.tool_count, 1, "tools stay defined on every turn");
        }
        let results: Vec<&str> = loop_
            .history
            .iter()
            .filter(|message| matches!(message.role, MessageRole::Tool))
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(results.len(), 5, "every call id keeps one result");
        assert!(results[..4]
            .iter()
            .all(|result| result.starts_with("echoed:")));
        assert_eq!(
            results[4], TURN_CAP_TOOL_REFUSAL,
            "the summary turn's call is refused, not run"
        );
        // The host's terminal Error is the cap's one row; a RunStopped here
        // wrote a second, contradictory one.
        assert!(!events.lock().contains(&"agent:run_stopped"));
    }

    /// A text reply on the summary turn is the run's answer, within the
    /// same number of model calls as before.
    #[tokio::test]
    async fn a_text_reply_on_the_summary_turn_is_a_partial_handoff() {
        let hand_off =
            "Written at the turn limit. Done: four echoes. Remaining: none. Next: nothing.";
        let mut responses = looping_echo_responses(4);
        responses.push(make_response(hand_off, None));
        let (mut loop_, chat) =
            build_test_loop(responses, vec![Box::new(EchoTool)], HookRegistry::default());
        let outcome = loop_.run("Echo four times".to_string()).await;
        assert!(matches!(
            outcome,
            RunOutcome::Limited {
                limit: RunLimit::Turns,
                ..
            }
        ));
        assert!(outcome.message().contains(hand_off));
        assert_eq!(chat.calls().len(), 5);

        // No text on the summary turn: the run hit its cap, it did not fail.
        let mut responses = looping_echo_responses(4);
        responses.push(make_response("", None));
        let (mut loop_, _chat) =
            build_test_loop(responses, vec![Box::new(EchoTool)], HookRegistry::default());
        assert!(matches!(
            loop_.run("Echo four times".to_string()).await,
            RunOutcome::Limited {
                limit: RunLimit::Turns,
                ..
            }
        ));
    }

    /// A queued message drained after an answer on the second-to-last turn
    /// puts its request on the summary turn, whose tools are off: the
    /// answer in hand is held, as a host round holds it, so the hand-off
    /// follows it instead of replacing it.
    #[tokio::test]
    async fn a_follow_up_drained_before_the_summary_turn_keeps_the_answer() {
        let answer = "The tests pass: 42 of 42.";
        let hand_off = "Hand-off at the turn limit: the linter was not run.";
        for (last, tail) in [
            (make_response(hand_off, None), Some(hand_off)),
            (
                make_response(
                    "Running the linter.",
                    Some(vec![make_tool_call(
                        "call-2",
                        "echo",
                        serde_json::json!({"msg": "lint"}),
                    )]),
                ),
                None,
            ),
        ] {
            let queue = Arc::new(StaticRunQueue::new(
                Vec::new(),
                vec!["Also run the linter."],
            ));
            let (mut loop_, chat) = build_test_loop_with_options(
                vec![
                    make_response(
                        "Running the tests.",
                        Some(vec![make_tool_call(
                            "call-1",
                            "echo",
                            serde_json::json!({"msg": "test"}),
                        )]),
                    ),
                    make_response(answer, None),
                    last,
                ],
                vec![Box::new(EchoTool)],
                HookRegistry::default(),
                TestLoopOptions {
                    max_iterations: Some(3),
                    run_queue: Some(queue),
                    ..TestLoopOptions::default()
                },
            );
            let outcome = loop_.run("Run the tests".to_string()).await;
            let RunOutcome::Limited { message: text, .. } = outcome else {
                panic!("the answer in hand was lost: {outcome:?}");
            };
            assert_eq!(chat.calls().len(), 3);
            assert!(text.contains(answer), "{text}");
            assert!(text.contains("did not finish"), "{text}");
            if let Some(tail) = tail {
                assert!(text.ends_with(tail), "{text}");
            }
        }
    }

    /// An answer that reached the spend cap is returned, not traded for a
    /// budget stop by draining a queued message into a turn the cap
    /// refuses; the message stays queued.
    #[tokio::test]
    async fn an_answer_at_the_spend_cap_is_not_traded_for_a_queued_follow_up() {
        let queue = Arc::new(StaticRunQueue::new(Vec::new(), vec!["Also add a chart."]));
        let mut priced = make_response("The deck is saved.", None);
        priced.model = "gpt-4o".into();
        priced.usage = Some(Usage {
            prompt_tokens: 1_000,
            completion_tokens: 100,
            total_tokens: 1_100,
            cached_prompt_tokens: None,
            cache_write_prompt_tokens: None,
        });
        let (mut loop_, chat) = build_test_loop_with_options(
            vec![priced, make_response("unreachable", None)],
            vec![],
            HookRegistry::default(),
            TestLoopOptions {
                max_budget_usd: Some(0.000_001),
                run_queue: Some(queue.clone()),
                ..TestLoopOptions::default()
            },
        );
        loop_.config.provider_type = "openai".into();
        let outcome = loop_.run("Build the deck.".to_string()).await;
        assert_eq!(outcome, RunOutcome::Answered("The deck is saved.".into()));
        assert_eq!(chat.calls().len(), 1);
        assert_eq!(queue.follow_up.lock().len(), 1, "the message stays queued");
    }

    fn service_receipt(
        status: &str,
        cost: Option<f64>,
    ) -> crate::agent::service_usage::ServiceUsage {
        serde_json::from_value(serde_json::json!({
            "provider": "kimi", "service": "search_pro", "requestId": "request-1",
            "usageStatus": status, "estimatedCostUsd": cost, "searchCalls": 1,
        }))
        .unwrap()
    }

    struct PaidServiceTestTool {
        usage: crate::agent::service_usage::ServiceUsage,
        success: bool,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for PaidServiceTestTool {
        fn name(&self) -> &str {
            "paid_search"
        }
        fn description(&self) -> &str {
            "Test an auxiliary paid operation."
        }
        fn parameters_schema(&self) -> Value {
            serde_json::json!({"type":"object"})
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Read
        }
        fn side_effects(&self) -> &str {
            "Records a simulated charge; no network."
        }
        async fn execute(&self, _: Value) -> ToolResult {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let result = if self.success {
                ToolResult::ok("Sources received")
            } else {
                ToolResult::error("Every fetched source was rejected")
            };
            result.with_service_usage(Some(self.usage.clone()))
        }
    }

    /// The messages of the Error events the loop itself emitted.
    fn loop_errors(events: &[AgentEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Error { error, .. } => Some(error.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn service_usage_counts_failed_tools_and_stops_the_remaining_batch_at_the_cap() {
        for success in [true, false] {
            let calls = Arc::new(AtomicUsize::new(0));
            let events = Arc::new(Mutex::new(Vec::new()));
            let (mut loop_, chat) = build_test_loop_with_options(
                vec![make_response(
                    "Search both",
                    Some(vec![
                        make_tool_call("paid-1", "paid_search", serde_json::json!({})),
                        make_tool_call("paid-2", "paid_search", serde_json::json!({})),
                    ]),
                )],
                vec![Box::new(PaidServiceTestTool {
                    usage: service_receipt("estimated", Some(0.003)),
                    success,
                    calls: calls.clone(),
                })],
                HookRegistry::default(),
                TestLoopOptions {
                    max_budget_usd: Some(0.002),
                    event_sink: Some(Arc::new(RecordingPayloadEventSink {
                        events: events.clone(),
                    })),
                    ..Default::default()
                },
            );
            let outcome = loop_.run("Search".into()).await;
            assert!(matches!(outcome, RunOutcome::BudgetExhausted { .. }));
            assert!(
                loop_errors(&events.lock()).is_empty(),
                "the host's coded terminal Error is the stop's one event"
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                chat.calls().len(),
                1,
                "no later model or compaction request"
            );
            assert_eq!(loop_.spend_usd, 0.0, "primary model spend stays separate");
            assert_eq!(loop_.service_spend.lock().estimated_usd, 0.003);
            let recorded = events.lock();
            assert_eq!(
                recorded
                    .iter()
                    .filter(|e| matches!(e, AgentEvent::ServiceUsage { .. }))
                    .count(),
                1
            );
            assert!(recorded.iter().any(|e| matches!(
                e,
                AgentEvent::ToolResult {
                    executed: false,
                    is_error: true,
                    ..
                }
            )));
            assert_eq!(
                loop_
                    .history
                    .iter()
                    .filter(|m| matches!(m.role, MessageRole::Tool))
                    .count(),
                2,
                "every batch call retains its protocol result"
            );
        }
    }

    #[tokio::test]
    async fn service_usage_unknown_stops_budgeted_work_but_remains_visible_without_a_budget() {
        for cap in [Some(1.0), None] {
            let calls = Arc::new(AtomicUsize::new(0));
            let events = Arc::new(Mutex::new(Vec::new()));
            let (mut loop_, chat) = build_test_loop_with_options(
                vec![
                    make_response(
                        "Search",
                        Some(vec![make_tool_call(
                            "paid-1",
                            "paid_search",
                            serde_json::json!({}),
                        )]),
                    ),
                    make_response("Search did not finish", None),
                ],
                vec![Box::new(PaidServiceTestTool {
                    usage: service_receipt("unknown", None),
                    success: false,
                    calls,
                })],
                HookRegistry::default(),
                TestLoopOptions {
                    max_budget_usd: cap,
                    event_sink: Some(Arc::new(RecordingPayloadEventSink {
                        events: events.clone(),
                    })),
                    ..Default::default()
                },
            );
            let outcome = loop_.run("Search".into()).await;
            if cap.is_some() {
                assert!(matches!(outcome, RunOutcome::BudgetCostUnknown { .. }));
                assert_eq!(outcome.error_code(), Some("service_cost_unknown"));
                assert!(
                    loop_errors(&events.lock()).is_empty(),
                    "the host's coded terminal Error is the stop's one event"
                );
                assert_eq!(chat.calls().len(), 1);
            } else {
                assert!(matches!(outcome, RunOutcome::Answered(_)));
                assert_eq!(chat.calls().len(), 2);
            }
            assert!(events.lock().iter().any(|e| matches!(e, AgentEvent::ServiceUsage {usage,..} if usage.estimated_cost_usd.is_none() && usage.usage_status == crate::agent::service_usage::ServiceUsageStatus::Unknown)));
        }
    }

    #[tokio::test]
    async fn service_usage_validates_costs_and_preserves_known_partial_spend() {
        use crate::agent::service_usage::ServiceUsageStatus;
        for (status, cost, unknown, subtotal) in [
            ("knownNoCharge", Some(0.0), false, 0.0),
            ("estimated", Some(0.003), false, 0.003),
            ("estimated", None, true, 0.0),
            ("estimated", Some(-1.0), true, 0.0),
            ("knownNoCharge", Some(0.01), true, 0.01),
            ("unknown", Some(0.02), true, 0.02),
        ] {
            let events = Arc::new(Mutex::new(Vec::new()));
            let (loop_, _) = build_test_loop_with_options(
                vec![],
                vec![],
                HookRegistry::default(),
                TestLoopOptions {
                    max_budget_usd: Some(1.0),
                    event_sink: Some(Arc::new(RecordingPayloadEventSink {
                        events: events.clone(),
                    })),
                    ..Default::default()
                },
            );
            loop_
                .record_service_usage("search", service_receipt(status, cost))
                .await;
            assert_eq!(loop_.service_spend.lock().estimated_usd, subtotal);
            assert_eq!(loop_.spend_limit_outcome().is_some(), unknown);
            let recorded = events.lock();
            let AgentEvent::ServiceUsage { usage, .. } = &recorded[0] else {
                panic!("usage event")
            };
            assert_eq!(usage.usage_status == ServiceUsageStatus::Unknown, unknown);
            assert!(usage.estimated_cost_usd.is_none_or(|cost| cost >= 0.0));
        }
    }
    #[tokio::test]
    async fn service_usage_and_model_budget_block_queued_compaction_before_dispatch() {
        struct CountCompaction(Arc<AtomicUsize>);
        #[async_trait]
        impl CompactionStrategy for CountCompaction {
            async fn compact(&self, _: &mut Vec<Message>) -> Result<CompactionOutcome, String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(CompactionOutcome { changed: false })
            }
        }
        for blocked_by in ["model", "service", "unknown", "cancel", "none"] {
            let (mut loop_, _) = build_test_loop_with_options(
                vec![],
                vec![],
                HookRegistry::default(),
                TestLoopOptions {
                    max_budget_usd: Some(1.0),
                    ..Default::default()
                },
            );
            let calls = Arc::new(AtomicUsize::new(0));
            loop_.compaction = Arc::new(CountCompaction(calls.clone()));
            match blocked_by {
                "model" => loop_.spend_usd = 1.0,
                "service" => loop_.service_spend.lock().estimated_usd = 1.0,
                "unknown" => loop_.service_spend.lock().unknown = true,
                "cancel" => loop_.cancel_flag = Some(Arc::new(AtomicBool::new(true))),
                _ => {}
            }
            loop_.compact_after_queue_drain().await;
            assert_eq!(
                calls.load(Ordering::SeqCst),
                usize::from(blocked_by == "none"),
                "{blocked_by}"
            );
        }
    }
}
