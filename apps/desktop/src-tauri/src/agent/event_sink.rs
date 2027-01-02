use super::tauri_approval::EventEmitter;
use crate::conversation::store::{self, AppendRunEventInput, RecordToolCallInput, RunEvent};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use tokio::sync::{mpsc, oneshot};

/// The stop reason a user's Stop carries: the loop's `RunStopped` reason and
/// the host's terminal `Error` code (`RunOutcome::error_code`).
pub const USER_STOP_REASON: &str = "user_stop";
/// The host's terminal `Error` codes for a spend-cap stop
/// (`RunOutcome::error_code`).
pub const BUDGET_EXHAUSTED_CODE: &str = "budget_exhausted";
pub const SERVICE_COST_UNKNOWN_CODE: &str = "service_cost_unknown";

/// Stops the loop records itself before it returns: a user stop as its
/// `RunStopped`. The host's terminal Error for the same stop is not written
/// a second time. A spend cap is not here: the loop emits nothing for it,
/// and the host's coded Error is its one row.
const LOOP_RECORDED_STOP_CODES: [&str; 1] = [USER_STOP_REASON];

#[derive(Debug, Clone)]
pub enum AgentEvent {
    TurnStart {
        session_id: String,
        iteration: u32,
    },
    TurnEnd {
        session_id: String,
        iteration: u32,
        tool_call_count: usize,
        model_duration_ms: u64,
    },
    Thinking {
        session_id: String,
    },
    Progress {
        session_id: String,
        phase: String,
        content: String,
        iteration: u32,
    },
    ModelFallback {
        session_id: String,
        from_provider_type: String,
        from_model: String,
        to_provider_type: String,
        to_model: String,
        reason: String,
    },
    ServiceUsage {
        session_id: String,
        tool_name: String,
        usage: Box<crate::agent::service_usage::ServiceUsage>,
    },
    Metrics {
        session_id: String,
        model: String,
        provider_type: String,
        /// The level the user chose, when the request carried it. None means
        /// the model ran at its default.
        reasoning_effort: Option<crate::model_catalog::ReasoningEffort>,
        prompt_tokens: u32,
        completion_tokens: u32,
        total_tokens: u32,
        /// Of `prompt_tokens`, how many the provider served from its prompt
        /// cache. None when it reported no figure, which is not zero.
        cached_prompt_tokens: Option<u32>,
        usage_estimated: bool,
        /// Estimated context bill by category (4 chars ≈ 1 token), so the
        /// UI can show *why* the window is filling: system prompt +
        /// fragments + pinned constraints vs tool definitions vs history.
        system_tokens_est: u32,
        tool_def_tokens_est: u32,
        history_tokens_est: u32,
        max_context_tokens: u32,
        compaction_trigger_tokens: u32,
        compaction_trigger_fraction: f32,
        tool_evidence_budget_tokens: u32,
    },
    ApprovalRequested {
        session_id: String,
        tool_name: String,
        reason: String,
        side_effects: String,
        category: String,
    },
    ApprovalResolved {
        session_id: String,
        tool_name: String,
        approved: bool,
        edited: bool,
        reason: Option<String>,
    },
    ToolCall {
        session_id: String,
        tool_name: String,
        tool_input: String,
    },
    ToolExecutionStart {
        session_id: String,
        tool_name: String,
        tool_input: String,
    },
    ToolExecutionEnd {
        session_id: String,
        tool_name: String,
        result: String,
        activity: Value,
        is_error: bool,
        duration_ms: u64,
    },
    ToolResult {
        session_id: String,
        tool_name: String,
        result: String,
        activity: Value,
        /// Includes rejection before execution; result text is never a status signal.
        is_error: bool,
        /// False for a rejected attempt that never entered Tool::execute.
        executed: bool,
    },
    QueuedMessage {
        session_id: String,
        mode: String,
        prompt: String,
    },
    RunStopped {
        session_id: String,
        reason: String,
        message: String,
    },
    /// A Grounded Research terminal answer failed the deterministic
    /// grounding checks after its one revision round. Quality path — the
    /// run fails OPEN and still returns the answer; this event is the
    /// audit trail.
    GroundingWarning {
        session_id: String,
        reasons: Vec<String>,
    },
    /// Citation records referenced by an accepted terminal answer, in dense
    /// `[1..k]` marker order. Emitted for every profile that used evidence.
    CitationsResolved {
        session_id: String,
        citations: Vec<serde_json::Value>,
    },
    AnchorsResolved {
        session_id: String,
        anchors: Vec<serde_json::Value>,
    },
    /// Incremental text of an in-progress assistant turn (streamed model
    /// output). Preview-only: the authoritative text arrives with `Done`,
    /// and a tool call on the same turn means the streamed text was prose
    /// before tools, not a final answer. Never persisted to the run ledger.
    AnswerDelta {
        session_id: String,
        iteration: u32,
        delta: String,
    },
    /// Incremental reasoning/thinking text of an in-progress assistant turn
    /// (reasoning-model streams). The ledger sink coalesces the fragments and
    /// persists each turn's complete text plus a bounded summary; the UI
    /// renders it collapsed with click-to-expand.
    ReasoningDelta {
        session_id: String,
        iteration: u32,
        delta: String,
    },
    FileChanged {
        session_id: String,
        file_path: String,
        change_type: String,
        additions: i32,
        deletions: i32,
    },
    /// A final response closes the run; task verification requires separate evidence.
    Done {
        session_id: String,
        content: String,
        /// Ledger message id of the persisted final assistant message, when
        /// the backend stored it before emitting this event. The frontend
        /// uses it to dedupe its own append path.
        assistant_message_id: Option<String>,
    },
    Error {
        session_id: String,
        error: String,
        /// Stable reason from `RunOutcome::error_code`, so a listener can tell
        /// a user stop from a crash without matching on `error`'s wording.
        /// Four frontend surfaces used to regex "stopped by user" out of that
        /// sentence. `None` for errors raised mid-run rather than as a run's
        /// terminal outcome.
        error_code: Option<String>,
    },
    ConversationLedgerEventAppended {
        thread_id: String,
        run_id: Option<String>,
        event_type: String,
        sequence: i64,
    },
}

impl AgentEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::TurnStart { .. } => "agent:turn_start",
            Self::TurnEnd { .. } => "agent:turn_end",
            Self::Thinking { .. } => "agent:thinking",
            Self::Progress { .. } => "agent:progress",
            Self::ModelFallback { .. } => "agent:model_fallback",
            Self::Metrics { .. } => "agent:metrics",
            Self::ServiceUsage { .. } => "agent:service_usage",
            Self::ApprovalRequested { .. } => "agent:approval_requested",
            Self::ApprovalResolved { .. } => "agent:approval_resolved",
            Self::ToolCall { .. } => "agent:tool_call",
            Self::ToolExecutionStart { .. } => "agent:tool_execution_start",
            Self::ToolExecutionEnd { .. } => "agent:tool_execution_end",
            Self::ToolResult { .. } => "agent:tool_result",
            Self::QueuedMessage { .. } => "agent:queued_message",
            Self::RunStopped { .. } => "agent:run_stopped",
            Self::GroundingWarning { .. } => "agent:grounding_warning",
            Self::CitationsResolved { .. } => "agent:citations_resolved",
            Self::AnchorsResolved { .. } => "agent:anchors_resolved",
            Self::AnswerDelta { .. } => "agent:answer_delta",
            Self::ReasoningDelta { .. } => "agent:reasoning_delta",
            Self::FileChanged { .. } => "agent:file_changed",
            Self::Done { .. } => "agent:done",
            Self::Error { .. } => "agent:error",
            Self::ConversationLedgerEventAppended { .. } => "conversation:ledger_event_appended",
        }
    }

    pub fn payload(&self) -> serde_json::Value {
        match self {
            Self::TurnStart {
                session_id,
                iteration,
            } => json!({
                "sessionId": session_id,
                "iteration": iteration,
            }),
            Self::TurnEnd {
                session_id,
                iteration,
                tool_call_count,
                model_duration_ms,
            } => json!({
                "sessionId": session_id,
                "iteration": iteration,
                "toolCallCount": tool_call_count,
                "modelDurationMs": model_duration_ms,
            }),
            Self::Thinking { session_id } => json!({ "sessionId": session_id }),
            Self::Progress {
                session_id,
                phase,
                content,
                iteration,
            } => json!({
                "sessionId": session_id,
                "phase": phase,
                "content": content,
                "iteration": iteration,
            }),
            Self::ModelFallback {
                session_id,
                from_provider_type,
                from_model,
                to_provider_type,
                to_model,
                reason,
            } => json!({
                "sessionId": session_id,
                "fromProviderType": from_provider_type,
                "fromModel": from_model,
                "toProviderType": to_provider_type,
                "toModel": to_model,
                "reason": reason,
            }),
            Self::ServiceUsage {
                session_id,
                tool_name,
                usage,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "usage": usage,
            }),
            Self::Metrics {
                session_id,
                model,
                provider_type,
                reasoning_effort,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cached_prompt_tokens,
                usage_estimated,
                system_tokens_est,
                tool_def_tokens_est,
                history_tokens_est,
                max_context_tokens,
                compaction_trigger_tokens,
                compaction_trigger_fraction,
                tool_evidence_budget_tokens,
            } => json!({
                "sessionId": session_id,
                "model": model,
                "providerType": provider_type,
                "reasoningEffort": reasoning_effort.map(|level| level.as_str()),
                "promptTokens": prompt_tokens,
                "completionTokens": completion_tokens,
                "totalTokens": total_tokens,
                "cachedPromptTokens": cached_prompt_tokens,
                "usageEstimated": usage_estimated,
                "systemTokensEst": system_tokens_est,
                "toolDefTokensEst": tool_def_tokens_est,
                "historyTokensEst": history_tokens_est,
                "maxContextTokens": max_context_tokens,
                "compactionTriggerTokens": compaction_trigger_tokens,
                "compactionTriggerFraction": compaction_trigger_fraction,
                "toolEvidenceBudgetTokens": tool_evidence_budget_tokens,
            }),
            Self::ApprovalRequested {
                session_id,
                tool_name,
                reason,
                side_effects,
                category,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "reason": reason,
                "sideEffects": side_effects,
                "category": category,
            }),
            Self::ApprovalResolved {
                session_id,
                tool_name,
                approved,
                edited,
                reason,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "approved": approved,
                "edited": edited,
                "reason": reason,
            }),
            Self::ToolCall {
                session_id,
                tool_name,
                tool_input,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "toolInput": tool_input,
            }),
            Self::ToolExecutionStart {
                session_id,
                tool_name,
                tool_input,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "toolInput": tool_input,
            }),
            Self::ToolExecutionEnd {
                session_id,
                tool_name,
                result,
                activity,
                is_error,
                duration_ms,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "result": result,
                "activity": activity,
                "isError": is_error,
                "durationMs": duration_ms,
            }),
            Self::ToolResult {
                session_id,
                tool_name,
                result,
                activity,
                is_error,
                executed,
            } => json!({
                "sessionId": session_id,
                "toolName": tool_name,
                "result": result,
                "activity": activity,
                "isError": is_error,
                "executed": executed,
            }),
            Self::QueuedMessage {
                session_id,
                mode,
                prompt,
            } => json!({
                "sessionId": session_id,
                "mode": mode,
                "prompt": prompt,
            }),
            Self::RunStopped {
                session_id,
                reason,
                message,
            } => json!({
                "sessionId": session_id,
                "reason": reason,
                "message": message,
            }),
            Self::GroundingWarning {
                session_id,
                reasons,
            } => json!({
                "sessionId": session_id,
                "reasons": reasons,
            }),
            Self::CitationsResolved {
                session_id,
                citations,
            } => json!({
                "sessionId": session_id,
                "citations": citations,
            }),
            Self::AnchorsResolved {
                session_id,
                anchors,
            } => json!({
                "sessionId": session_id,
                "anchors": anchors,
            }),
            Self::AnswerDelta {
                session_id,
                iteration,
                delta,
            }
            | Self::ReasoningDelta {
                session_id,
                iteration,
                delta,
            } => json!({
                "sessionId": session_id,
                "iteration": iteration,
                "delta": delta,
            }),
            Self::FileChanged {
                session_id,
                file_path,
                change_type,
                additions,
                deletions,
            } => json!({
                "sessionId": session_id,
                "filePath": file_path,
                "changeType": change_type,
                "additions": additions,
                "deletions": deletions,
            }),
            Self::Done {
                session_id,
                content,
                assistant_message_id,
            } => json!({
                "sessionId": session_id,
                "content": content,
                "assistantMessageId": assistant_message_id,
                "finalVerdict": null,
            }),
            Self::Error {
                session_id,
                error,
                error_code,
            } => json!({
                "sessionId": session_id,
                "error": error,
                "errorCode": error_code,
            }),
            Self::ConversationLedgerEventAppended {
                thread_id,
                run_id,
                event_type,
                sequence,
            } => json!({
                "threadId": thread_id,
                "runId": run_id,
                "eventType": event_type,
                "sequence": sequence,
            }),
        }
    }
}

#[async_trait]
pub trait EventSink: Send + Sync {
    async fn emit(&self, event: AgentEvent);

    /// Emit a call's end and its result, which always arrive together, so a
    /// ledger can save both in one transaction.
    async fn emit_tool_outcome(&self, finished: AgentEvent, result: AgentEvent) {
        self.emit(finished).await;
        self.emit(result).await;
    }

    /// Finish earlier activity writes before the host finalizes this run.
    async fn flush(&self) {}
}

pub struct TauriEventSink {
    emitter: Arc<dyn EventEmitter>,
}

impl TauriEventSink {
    pub fn new(emitter: Arc<dyn EventEmitter>) -> Self {
        Self { emitter }
    }
}

#[async_trait]
impl EventSink for TauriEventSink {
    async fn emit(&self, event: AgentEvent) {
        self.emitter.emit(event.name(), event.payload()).await;
    }
}

/// `thread_messages.source` of a user message taken mid-run from the queue.
pub const QUEUED_MESSAGE_SOURCE: &str = "run_queue";

pub struct LedgerEventSink {
    ledger: Arc<RunLedger>,
    writer: OnceLock<mpsc::Sender<LedgerWrite>>,
}

enum LedgerWrite {
    Events(Arc<Vec<AgentEvent>>, Option<oneshot::Sender<()>>),
    Flush(oneshot::Sender<()>),
}

struct RunLedger {
    inner: Arc<dyn EventSink>,
    thread_id: String,
    run_id: String,
    tool_call_ids: Mutex<HashMap<String, String>>,
    /// Preserve failed execution outcomes when the later result updates the same row.
    /// Pre-execution rejections also carry their own typed error outcome.
    failed_tool_calls: Mutex<HashSet<String>>,
    reasoning_by_iteration: Mutex<HashMap<u32, String>>,
    warned_about_history: std::sync::atomic::AtomicBool,
}

impl LedgerEventSink {
    pub fn new(inner: Arc<dyn EventSink>, thread_id: String, run_id: String) -> Self {
        Self {
            ledger: Arc::new(RunLedger {
                inner,
                thread_id,
                run_id,
                tool_call_ids: Mutex::new(HashMap::new()),
                failed_tool_calls: Mutex::new(HashSet::new()),
                reasoning_by_iteration: Mutex::new(HashMap::new()),
                warned_about_history: false.into(),
            }),
            writer: OnceLock::new(),
        }
    }

    fn writer(&self) -> &mpsc::Sender<LedgerWrite> {
        self.writer.get_or_init(|| {
            // One ordered queue per run. Slow storage can apply backpressure
            // without building an unbounded list of pending activities.
            let (tx, mut rx) = mpsc::channel(32);
            let ledger = self.ledger.clone();
            tokio::spawn(async move {
                while let Some(write) = rx.recv().await {
                    match write {
                        LedgerWrite::Flush(done) => {
                            let _ = done.send(());
                        }
                        LedgerWrite::Events(events, done) => {
                            let db_events = events.clone();
                            let run = ledger.clone();
                            // SQLite may wait for the connection or for another writer.
                            let notices = match tokio::task::spawn_blocking(move || {
                                run.persist_all(&db_events)
                            })
                            .await
                            {
                                Ok(notices) => notices,
                                Err(error) => ledger
                                    .history_warning(&events[0], "write activity", error)
                                    .into_iter()
                                    .collect(),
                            };
                            drop(events);
                            for notice in notices {
                                ledger.inner.emit(notice).await;
                            }
                            if let Some(done) = done {
                                let _ = done.send(());
                            }
                        }
                    }
                }
            });
            tx
        })
    }
}

impl RunLedger {
    fn history_warning(
        &self,
        event: &AgentEvent,
        operation: &str,
        error: impl std::fmt::Display,
    ) -> Option<AgentEvent> {
        tracing::warn!(target: "agent::event_sink", run_id = %self.run_id, %operation, %error, "run history write failed");
        if self
            .warned_about_history
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return None;
        }
        let payload = event.payload();
        Some(AgentEvent::Progress {
            session_id: payload["sessionId"].as_str()?.into(),
            phase: "ledger_write_failed".into(),
            iteration: payload["iteration"].as_u64().unwrap_or(0) as u32,
            content: "GlassWork could not save part of this run's activity. Its history may be incomplete after reopening.".into(),
        })
    }

    fn capture_reasoning_delta(&self, iteration: u32, delta: &str) {
        // Full-retention ceiling, not a display bound: the durable trace
        // keeps the complete reasoning text (rendered collapsed, expand on
        // click — the OpenCode model). The cap only stops a pathological
        // stream from growing the row without limit; it keeps the TAIL.
        const MAX_BUFFER_CHARS: usize = 200_000;
        let mut buffers = self.reasoning_by_iteration.lock();
        let buffer = buffers.entry(iteration).or_default();
        buffer.push_str(delta);
        if buffer.chars().count() > MAX_BUFFER_CHARS {
            *buffer = buffer
                .chars()
                .rev()
                .take(MAX_BUFFER_CHARS)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
        }
    }

    /// The turn's full reasoning text plus its bounded summary (the
    /// collapsed-row label). None when the turn produced no reasoning.
    fn take_reasoning(&self, iteration: u32) -> Option<(String, Option<String>)> {
        let reasoning = self.reasoning_by_iteration.lock().remove(&iteration)?;
        if reasoning.trim().is_empty() {
            return None;
        }
        let summary = summarize_reasoning(&reasoning);
        Some((reasoning, summary))
    }

    /// A message the user sent mid-run joins the conversation where the
    /// loop took it: a user message on the active branch, under the run.
    /// The next run's context and a reloaded transcript both read that
    /// branch, so without this row the turn existed only in the loop's
    /// memory. Returns the message id for the run event to point at.
    fn persist_queued_message(
        &self,
        mode: &str,
        prompt: &str,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        store::get_thread(&self.thread_id)
            .and_then(|thread| {
                let thread =
                    thread.ok_or_else(|| format!("thread {} does not exist", self.thread_id))?;
                store::append_message(store::AppendMessageInput {
                    id: None,
                    thread_id: thread.id,
                    project_id: thread.project_id,
                    parent_message_id: None,
                    use_active_leaf_parent: true,
                    role: "user".to_string(),
                    mode: thread.mode,
                    content: prompt.to_string(),
                    content_format: None,
                    status: None,
                    source: QUEUED_MESSAGE_SOURCE.to_string(),
                    created_at: None,
                    run_id: Some(self.run_id.clone()),
                    retry_of_message_id: None,
                    metadata: json!({ "queueMode": mode }),
                })
            })
            .map(|message| message.id)
    }

    fn persist_reasoning_summary(
        &self,
        iteration: u32,
        event: &AgentEvent,
        notices: &mut Vec<AgentEvent>,
    ) {
        let Some((reasoning, summary)) = self.take_reasoning(iteration) else {
            return;
        };
        let input = AppendRunEventInput {
            id: None,
            run_id: self.run_id.clone(),
            thread_id: self.thread_id.clone(),
            sequence: None,
            event_type: "thinking".to_string(),
            summary: "Thinking".to_string(),
            detail: json!({
                "iteration": iteration,
                "summary": summary,
                "reasoning": reasoning,
            }),
            group_id: Some(format!("{}:thinking:{iteration}", self.run_id)),
            parent_event_id: None,
            started_at: None,
            finished_at: Some(chrono::Utc::now()),
            status: Some("complete".to_string()),
        };
        match store::append_run_event(input) {
            Ok(saved) => notices.push(ledger_notice(saved)),
            Err(error) => {
                notices.extend(self.history_warning(event, "save reasoning summary", error))
            }
        }
    }

    fn to_run_event(&self, event: &AgentEvent) -> AppendRunEventInput {
        let (event_type, summary, detail, status) = match event {
            AgentEvent::TurnStart { iteration, .. } => (
                "model_request",
                format!("Started model turn {iteration}"),
                json!({ "iteration": iteration }),
                "running",
            ),
            AgentEvent::TurnEnd {
                iteration,
                tool_call_count,
                model_duration_ms,
                ..
            } => (
                "model_request",
                format!("Completed model turn {iteration}"),
                json!({
                    "iteration": iteration,
                    "toolCallCount": tool_call_count,
                    "modelDurationMs": model_duration_ms,
                }),
                "complete",
            ),
            AgentEvent::Thinking { .. } => {
                ("thinking", "Thinking".to_string(), json!({}), "running")
            }
            AgentEvent::Progress {
                phase,
                content,
                iteration,
                ..
            } => (
                "progress",
                preview(content, 180),
                json!({
                    "phase": phase,
                    "contentPreview": preview(content, 1_200),
                    "iteration": iteration,
                }),
                "complete",
            ),
            AgentEvent::ModelFallback {
                from_provider_type,
                from_model,
                to_provider_type,
                to_model,
                reason,
                ..
            } => (
                "model_fallback",
                format!("Switched model to {to_model}"),
                json!({
                    "fromProviderType": from_provider_type,
                    "fromModel": from_model,
                    "toProviderType": to_provider_type,
                    "toModel": to_model,
                    "reasonPreview": preview(reason, 320),
                }),
                "complete",
            ),
            AgentEvent::ServiceUsage {
                tool_name, usage, ..
            } => (
                "service_usage",
                "Recorded auxiliary service usage".to_string(),
                json!({ "toolName": tool_name, "usage": usage }),
                if usage.usage_status == crate::agent::service_usage::ServiceUsageStatus::Unknown {
                    "warning"
                } else {
                    "complete"
                },
            ),
            AgentEvent::Metrics {
                model,
                provider_type,
                reasoning_effort,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cached_prompt_tokens,
                usage_estimated,
                system_tokens_est,
                tool_def_tokens_est,
                history_tokens_est,
                max_context_tokens,
                compaction_trigger_tokens,
                compaction_trigger_fraction,
                tool_evidence_budget_tokens,
                ..
            } => (
                "model_usage",
                "Recorded model usage".to_string(),
                json!({
                    "model": model,
                    "providerType": provider_type,
                    "reasoningEffort": reasoning_effort.map(|level| level.as_str()),
                    "promptTokens": prompt_tokens,
                    "completionTokens": completion_tokens,
                    "totalTokens": total_tokens,
                    "cachedPromptTokens": cached_prompt_tokens,
                    "usageEstimated": usage_estimated,
                    "systemTokensEst": system_tokens_est,
                    "toolDefTokensEst": tool_def_tokens_est,
                    "historyTokensEst": history_tokens_est,
                    "maxContextTokens": max_context_tokens,
                    "compactionTriggerTokens": compaction_trigger_tokens,
                    "compactionTriggerFraction": compaction_trigger_fraction,
                    "toolEvidenceBudgetTokens": tool_evidence_budget_tokens,
                }),
                "complete",
            ),
            AgentEvent::ApprovalRequested {
                tool_name,
                reason,
                side_effects,
                category,
                ..
            } => (
                "approval_requested",
                format!("Requested approval for {tool_name}"),
                json!({
                    "toolName": tool_name,
                    "reasonPreview": preview(reason, 320),
                    "sideEffects": side_effects,
                    "category": category,
                }),
                "running",
            ),
            AgentEvent::ApprovalResolved {
                tool_name,
                approved,
                edited,
                reason,
                ..
            } => (
                "approval_resolved",
                if *approved {
                    format!("Approved {tool_name}")
                } else {
                    format!("Denied {tool_name}")
                },
                json!({
                    "toolName": tool_name,
                    "approved": approved,
                    "edited": edited,
                    "reasonPreview": reason.as_deref().map(|value| preview(value, 320)),
                }),
                if *approved { "complete" } else { "failed" },
            ),
            AgentEvent::ToolCall {
                tool_name,
                tool_input,
                ..
            } => (
                canonical_tool_event_type(tool_name),
                format!("Prepared {tool_name}"),
                json!({
                    "phase": "prepared",
                    "toolName": tool_name,
                    "inputPreview": tool_input_preview(tool_name, tool_input),
                }),
                "running",
            ),
            AgentEvent::ToolExecutionStart {
                tool_name,
                tool_input,
                ..
            } => (
                canonical_tool_event_type(tool_name),
                format!("Started {tool_name}"),
                json!({
                    "phase": "started",
                    "toolName": tool_name,
                    "inputPreview": tool_input_preview(tool_name, tool_input),
                }),
                "running",
            ),
            AgentEvent::ToolExecutionEnd {
                tool_name,
                result,
                activity,
                is_error,
                duration_ms,
                ..
            } => (
                "tool_result",
                format!("Finished {tool_name}"),
                json!({
                    "phase": "finished",
                    "toolName": tool_name,
                    "resultPreview": tool_result_preview(tool_name, result, 320),
                    "activity": activity,
                    "isError": is_error,
                    "durationMs": duration_ms,
                }),
                if *is_error { "failed" } else { "complete" },
            ),
            AgentEvent::ToolResult {
                tool_name,
                result,
                activity,
                is_error,
                executed,
                ..
            } => (
                "tool_result",
                format!("Recorded {tool_name} result"),
                json!({
                    "phase": "result",
                    "toolName": tool_name,
                    "resultPreview": tool_result_preview(tool_name, result, 320),
                    "activity": activity,
                    "isError": is_error,
                    "executed": executed,
                }),
                if *is_error { "failed" } else { "complete" },
            ),
            AgentEvent::QueuedMessage { mode, prompt, .. } => (
                "model_turn",
                "Queued follow-up message".to_string(),
                json!({
                    "mode": mode,
                    "promptPreview": preview(prompt, 240),
                }),
                "complete",
            ),
            // A user stop is not a failure, and the durable record has to say
            // so: the run row is finalized `cancelled` (see
            // `commands/simple_loop.rs::run_error_terminal_status`), so
            // stamping this row "failed" left ONE stop described two
            // contradictory ways in the ledger, and a stopped run could
            // rehydrate as a red "Run failed". `status` is compared, never
            // matched exhaustively — the frontend asks `=== 'failed'` and
            // `=== 'complete'` — so "cancelled" reads as neither, which is
            // what a stop is.
            //
            // `event_type` stays "error" for now: the activity presenter
            // treats `eventType === 'error'` as failed
            // (runEventPresentation.ts:52), so a stop still renders in the
            // review lane. Giving stops their own durable event type needs a
            // frontend arm to land with it.
            AgentEvent::RunStopped {
                reason, message, ..
            } => (
                "error",
                "Run stopped".to_string(),
                json!({
                    "reason": reason,
                    "messagePreview": preview(message, 240),
                }),
                "cancelled",
            ),
            AgentEvent::GroundingWarning { reasons, .. } => (
                "grounding_warning",
                "Answer failed grounding checks".to_string(),
                json!({ "reasons": reasons }),
                // Not "complete". A run whose grounding failed rendered as a
                // green success row, which is the opposite of what happened.
                "warning",
            ),
            AgentEvent::CitationsResolved { citations, .. } => (
                "citations_resolved",
                format!("Resolved {} citations", citations.len()),
                json!({ "count": citations.len() }),
                "complete",
            ),
            AgentEvent::AnchorsResolved { anchors, .. } => (
                "anchors_resolved",
                format!("Resolved {} anchors", anchors.len()),
                json!({ "count": anchors.len() }),
                "complete",
            ),
            // Unreachable: answer/reasoning deltas take the early
            // passthrough in emit(); the arms exist to keep the match
            // exhaustive.
            AgentEvent::AnswerDelta { iteration, .. }
            | AgentEvent::ReasoningDelta { iteration, .. } => (
                "progress",
                "Streaming answer".to_string(),
                json!({ "iteration": iteration }),
                "complete",
            ),
            AgentEvent::FileChanged {
                file_path,
                change_type,
                additions,
                deletions,
                ..
            } => (
                "file_write",
                format!("Changed {}", display_path(file_path)),
                json!({
                    "filePath": file_path,
                    "changeType": change_type,
                    "additions": additions,
                    "deletions": deletions,
                }),
                "complete",
            ),
            AgentEvent::Done {
                content,
                assistant_message_id,
                ..
            } => (
                "output_created",
                "Assistant response ready".to_string(),
                json!({
                    "contentChars": content.chars().count(),
                    "assistantMessageId": assistant_message_id,
                }),
                "complete",
            ),
            AgentEvent::Error {
                error, error_code, ..
            } => (
                "error",
                if matches!(
                    error_code.as_deref(),
                    Some(
                        "no_progress"
                            | "budget_admission_denied"
                            | "budget_exhausted"
                            | "max_iterations"
                            | "max_tool_calls"
                            | "max_output_tokens"
                            | "service_cost_unknown"
                    )
                ) {
                    "Run paused"
                } else {
                    "Run failed"
                }
                .to_string(),
                json!({
                    "errorPreview": preview(error, 320),
                    "errorCode": error_code,
                }),
                "failed",
            ),
            AgentEvent::ConversationLedgerEventAppended { event_type, .. } => (
                "ledger_notification",
                "Conversation ledger event appended".to_string(),
                json!({ "eventType": event_type }),
                "complete",
            ),
        };

        let group_id = run_event_group_id(&self.run_id, event_type, event);

        AppendRunEventInput {
            id: None,
            run_id: self.run_id.clone(),
            thread_id: self.thread_id.clone(),
            sequence: None,
            event_type: event_type.to_string(),
            summary,
            detail,
            group_id,
            parent_event_id: None,
            started_at: None,
            finished_at: status_needs_finish(status),
            status: Some(status.to_string()),
        }
    }

    fn to_tool_call(
        &self,
        event: &AgentEvent,
        run_event: &RunEvent,
    ) -> Option<RecordToolCallInput> {
        match event {
            AgentEvent::ToolCall {
                tool_name,
                tool_input,
                ..
            } => Some(RecordToolCallInput {
                id: Some(self.tool_call_id("prepare", tool_name, Some(tool_input), run_event)),
                run_id: self.run_id.clone(),
                event_id: run_event.id.clone(),
                tool_name: tool_name.clone(),
                status: "running".to_string(),
                input_summary: Some(preview(tool_input, 240)),
                input_json: Some(parse_json_preview(tool_input, 2_000)),
                output_summary: None,
                output_json: None,
                started_at: Some(run_event.started_at),
                finished_at: run_event.finished_at,
            }),
            AgentEvent::ToolExecutionStart {
                tool_name,
                tool_input,
                ..
            } => Some(RecordToolCallInput {
                id: Some(self.tool_call_id("start", tool_name, Some(tool_input), run_event)),
                run_id: self.run_id.clone(),
                event_id: run_event.id.clone(),
                tool_name: tool_name.clone(),
                status: "running".to_string(),
                input_summary: Some(preview(tool_input, 240)),
                input_json: Some(parse_json_preview(tool_input, 2_000)),
                output_summary: None,
                output_json: None,
                started_at: Some(run_event.started_at),
                finished_at: run_event.finished_at,
            }),
            AgentEvent::ToolExecutionEnd {
                tool_name,
                result,
                activity,
                is_error,
                ..
            } => Some(RecordToolCallInput {
                id: Some(self.remember_tool_outcome(
                    self.tool_call_id("finish", tool_name, None, run_event),
                    *is_error,
                )),
                run_id: self.run_id.clone(),
                event_id: run_event.id.clone(),
                tool_name: tool_name.clone(),
                status: if *is_error { "failed" } else { "complete" }.to_string(),
                // The end-of-execution event doesn't carry the input; a None
                // here keeps the full input recorded by the prepare/start
                // phase instead of overwriting it with a fabricated `{}`.
                input_summary: None,
                input_json: None,
                output_summary: Some(preview(result, 320)),
                output_json: Some(json!({
                    "preview": tool_result_preview(tool_name, result, 2_000),
                    "activity": activity,
                    "isError": is_error,
                })),
                started_at: Some(run_event.started_at),
                finished_at: run_event.finished_at.or_else(|| Some(chrono::Utc::now())),
            }),
            AgentEvent::ToolResult {
                tool_name,
                result,
                activity,
                is_error,
                executed,
                ..
            } => {
                let id = self.remember_tool_outcome(
                    self.tool_call_id("result", tool_name, None, run_event),
                    *is_error,
                );
                // A rejection has no execution-end event. Keep its explicit
                // outcome, while never upgrading a failed execution to complete.
                let status = if self.tool_call_failed(&id) {
                    "failed"
                } else {
                    "complete"
                };
                Some(RecordToolCallInput {
                    id: Some(id),
                    run_id: self.run_id.clone(),
                    event_id: run_event.id.clone(),
                    tool_name: tool_name.clone(),
                    status: status.to_string(),
                    input_summary: None,
                    input_json: None,
                    output_summary: Some(preview(result, 320)),
                    output_json: Some(json!({
                        "preview": tool_result_preview(tool_name, result, 2_000),
                        "activity": activity,
                        "isError": is_error,
                        "executed": executed,
                    })),
                    started_at: Some(run_event.started_at),
                    finished_at: run_event.finished_at.or_else(|| Some(chrono::Utc::now())),
                })
            }
            _ => None,
        }
    }

    /// Record whether a tool call errored, keyed by the `tool_calls` row id
    /// its phases share, and hand the id back so the caller reads naturally.
    fn remember_tool_outcome(&self, id: String, is_error: bool) -> String {
        if is_error {
            self.failed_tool_calls.lock().insert(id.clone());
        }
        id
    }

    fn tool_call_failed(&self, id: &str) -> bool {
        self.failed_tool_calls.lock().contains(id)
    }

    fn tool_call_id(
        &self,
        phase: &str,
        tool_name: &str,
        tool_input: Option<&str>,
        run_event: &RunEvent,
    ) -> String {
        let key = stable_group_component(tool_name);
        let mut ids = self.tool_call_ids.lock();
        if phase == "prepare" {
            let id = stable_tool_call_id(&self.run_id, tool_name, tool_input, run_event.sequence);
            ids.insert(key, id.clone());
            return id;
        }
        if phase == "start" {
            let id = ids.entry(key).or_insert_with(|| {
                stable_tool_call_id(&self.run_id, tool_name, tool_input, run_event.sequence)
            });
            return id.clone();
        }
        ids.get(&key).cloned().unwrap_or_else(|| {
            let id = stable_tool_call_id(&self.run_id, tool_name, tool_input, run_event.sequence);
            ids.insert(key, id.clone());
            id
        })
    }
}

impl RunLedger {
    /// Several events are one tool outcome: save them in one transaction. If
    /// that fails it rolls back whole, and each event is saved on its own, so
    /// one bad row cannot take the other's evidence with it.
    fn persist_all(&self, events: &[AgentEvent]) -> Vec<AgentEvent> {
        if events.len() > 1 {
            let saved = store::with_activity_write(|conn| {
                let mut notices = Vec::new();
                for event in events {
                    let run_event = store::append_run_event_conn(conn, self.to_run_event(event))?;
                    if let Some(input) = self.to_tool_call(event, &run_event) {
                        store::record_tool_call_conn(conn, input)?;
                    }
                    notices.push(ledger_notice(run_event));
                }
                Ok(notices)
            });
            match saved {
                Ok(notices) => return notices,
                Err(error) => {
                    tracing::warn!(target: "agent::event_sink", run_id = %self.run_id, %error, "tool outcome not saved together; saving each event alone");
                }
            }
        }
        events
            .iter()
            .flat_map(|event| self.persist(event))
            .collect()
    }

    fn persist(&self, event: &AgentEvent) -> Vec<AgentEvent> {
        let mut notices = Vec::new();
        // A user stop has one durable row: the loop's `RunStopped`
        // ("Run stopped", cancelled). The host's terminal Error for the
        // same stop still goes out live, because `agent:error` is what ends
        // the Workroom lane, but a second row rehydrated every user stop as
        // "Run failed".
        if matches!(
            event,
            AgentEvent::Error { error_code: Some(code), .. }
                if LOOP_RECORDED_STOP_CODES.contains(&code.as_str())
        ) {
            return notices;
        }
        if let AgentEvent::TurnEnd { iteration, .. } = event {
            self.persist_reasoning_summary(*iteration, event, &mut notices);
        }
        let mut run_event = self.to_run_event(event);
        if let AgentEvent::QueuedMessage { mode, prompt, .. } = event {
            match self.persist_queued_message(mode, prompt) {
                Ok(message_id) => run_event.detail["messageId"] = json!(message_id),
                Err(error) => {
                    notices.extend(self.history_warning(event, "save queued message", error))
                }
            }
        }
        match store::append_run_event(run_event) {
            Ok(run_event) => {
                if let Some(input) = self.to_tool_call(event, &run_event) {
                    if let Err(error) = store::record_tool_call(input) {
                        notices.extend(self.history_warning(event, "record tool evidence", error));
                    }
                }
                notices.push(ledger_notice(run_event));
            }
            Err(error) => {
                notices.extend(self.history_warning(event, "save run activity", error));
            }
        }
        notices
    }
}

fn ledger_notice(event: RunEvent) -> AgentEvent {
    AgentEvent::ConversationLedgerEventAppended {
        thread_id: event.thread_id,
        run_id: Some(event.run_id),
        event_type: event.event_type,
        sequence: event.sequence,
    }
}

#[async_trait]
impl EventSink for LedgerEventSink {
    async fn emit(&self, event: AgentEvent) {
        match &event {
            AgentEvent::ReasoningDelta {
                iteration, delta, ..
            } => {
                self.ledger.capture_reasoning_delta(*iteration, delta);
                self.ledger.inner.emit(event).await;
                return;
            }
            AgentEvent::AnswerDelta { .. } | AgentEvent::ConversationLedgerEventAppended { .. } => {
                self.ledger.inner.emit(event).await;
                return;
            }
            _ => {}
        }
        // Only progress is a live status that may be shown before persistence.
        // Approvals, tool evidence and terminal events keep their write acknowledgement.
        let acknowledge = !matches!(event, AgentEvent::Progress { .. });
        self.save_then_emit(vec![event], acknowledge).await;
    }

    async fn emit_tool_outcome(&self, finished: AgentEvent, result: AgentEvent) {
        self.save_then_emit(vec![finished, result], true).await;
    }

    async fn flush(&self) {
        if let Some(writer) = self.writer.get() {
            let (done, wait) = oneshot::channel();
            if writer.send(LedgerWrite::Flush(done)).await.is_ok() {
                let _ = wait.await;
            }
        }
    }
}

impl LedgerEventSink {
    async fn save_then_emit(&self, events: Vec<AgentEvent>, acknowledge: bool) {
        let events = Arc::new(events);
        let acknowledgement = acknowledge.then(oneshot::channel);
        let (done, wait) = acknowledgement.unzip();
        let queued = self
            .writer()
            .send(LedgerWrite::Events(events.clone(), done))
            .await
            .is_ok();
        let acknowledged = match wait {
            Some(wait) if queued => wait.await.is_ok(),
            _ => queued,
        };
        if !acknowledged {
            if let Some(warning) =
                self.ledger
                    .history_warning(&events[0], "write run activity", "writer closed")
            {
                self.ledger.inner.emit(warning).await;
            }
        }
        for event in Arc::unwrap_or_clone(events) {
            self.ledger.inner.emit(event).await;
        }
    }
}

pub struct NoopEventSink;

#[async_trait]
impl EventSink for NoopEventSink {
    async fn emit(&self, _event: AgentEvent) {}
}

fn canonical_tool_event_type(tool_name: &str) -> &'static str {
    match tool_name {
        "shell" | "bash" | "run_shell_command" => "terminal",
        "file_read" | "document_read" | "read_file" | "parallel_read" => "file_read",
        "file_write" | "file_edit" | "edit" | "write_file" | "edit_file" => "file_write",
        "grep" | "list_directory" | "search" => "search",
        "web_research" => "web_research",
        "url_fetch" => "url_fetch",
        _ => "tool_call",
    }
}

fn run_event_group_id(run_id: &str, event_type: &str, event: &AgentEvent) -> Option<String> {
    let key = match event {
        AgentEvent::TurnStart { .. }
        | AgentEvent::TurnEnd { .. }
        | AgentEvent::Metrics { .. }
        | AgentEvent::Progress { .. }
        | AgentEvent::ModelFallback { .. }
        | AgentEvent::QueuedMessage { .. }
        | AgentEvent::AnswerDelta { .. }
        | AgentEvent::ReasoningDelta { .. } => "model".to_string(),
        AgentEvent::ApprovalRequested { tool_name, .. }
        | AgentEvent::ApprovalResolved { tool_name, .. } => {
            format!("approval:{}", stable_group_component(tool_name))
        }
        AgentEvent::Thinking { .. } => "thinking".to_string(),
        AgentEvent::ToolCall { tool_name, .. }
        | AgentEvent::ToolExecutionStart { tool_name, .. }
        | AgentEvent::ToolExecutionEnd { tool_name, .. }
        | AgentEvent::ToolResult { tool_name, .. } => {
            format!("tool:{}", stable_group_component(tool_name))
        }
        AgentEvent::ServiceUsage { .. } => "service".to_string(),
        AgentEvent::FileChanged { .. } => "files".to_string(),
        AgentEvent::Done { .. } => "output".to_string(),
        AgentEvent::GroundingWarning { .. }
        | AgentEvent::CitationsResolved { .. }
        | AgentEvent::AnchorsResolved { .. } => "citations".to_string(),
        AgentEvent::RunStopped { .. } | AgentEvent::Error { .. } => "errors".to_string(),
        AgentEvent::ConversationLedgerEventAppended { .. } => "ledger".to_string(),
    };
    if key.starts_with("tool:") || key.starts_with("approval:") {
        Some(format!("{run_id}:{key}"))
    } else {
        Some(format!("{run_id}:{event_type}:{key}"))
    }
}

fn stable_group_component(value: &str) -> String {
    let normalized = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string();
    if normalized.is_empty() {
        "tool".to_string()
    } else {
        normalized
    }
}

fn stable_tool_call_id(
    run_id: &str,
    tool_name: &str,
    tool_input: Option<&str>,
    sequence: i64,
) -> String {
    let input_hash = tool_input
        .filter(|value| !value.trim().is_empty())
        .map(short_stable_hash)
        .unwrap_or_else(|| "event".to_string());
    format!(
        "tool_{}_{}_{}_{}",
        stable_group_component(run_id),
        stable_group_component(tool_name),
        input_hash,
        sequence
    )
}

fn short_stable_hash(value: &str) -> String {
    let mut hash = 5381_u64;
    for byte in value.as_bytes() {
        hash = ((hash << 5).wrapping_add(hash)) ^ u64::from(*byte);
    }
    format!("{hash:x}")
}

fn preview(value: &str, max_chars: usize) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    format!(
        "{}...",
        collapsed
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect::<String>()
    )
}

/// Shell diagnostics need the tail after dependency/build noise, including
/// after ledger rehydration. This is a bounded UI preview, not model context
/// or a replacement for the original result archive.
fn tool_result_preview(tool_name: &str, value: &str, max_chars: usize) -> String {
    if tool_name != "shell" {
        return preview(value, max_chars);
    }
    const LIMIT: usize = 4_000;
    const NOTICE: &str = "\n… [middle omitted from stored command preview] …\n";
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= LIMIT {
        return value.to_string();
    }
    let tail = LIMIT - 1_000 - NOTICE.chars().count();
    format!(
        "{}{}{}",
        chars[..1_000].iter().collect::<String>(),
        NOTICE,
        chars[chars.len() - tail..].iter().collect::<String>()
    )
}

fn tool_input_preview(tool_name: &str, value: &str) -> String {
    // Shell input is already retained in tool_calls. Keep valid, exact JSON
    // in the lifecycle too: cutting at 240 chars loses command/cwd on reload.
    if tool_name == "shell" {
        value.to_string()
    } else {
        preview(value, 240)
    }
}

fn summarize_reasoning(value: &str) -> Option<String> {
    const MAX_SUMMARY_CHARS: usize = 520;
    let normalized = value
        .replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.is_empty() {
        return None;
    }
    let sentences = split_sentences(&normalized)
        .into_iter()
        .filter(|sentence| !looks_like_inferred_user_profile(sentence))
        .collect::<Vec<_>>();
    if sentences.is_empty() {
        return None;
    }
    let action_markers = [
        "check", "verify", "inspect", "read", "search", "research", "compare", "analy", "draft",
        "summari", "identify", "found", "need to", "will", "let me", "i'll", "i should",
    ];
    let candidates = sentences
        .iter()
        .filter(|sentence| {
            let lower = sentence.to_ascii_lowercase();
            action_markers.iter().any(|marker| lower.contains(marker))
        })
        .cloned()
        .collect::<Vec<_>>();
    let source = if candidates.is_empty() {
        &sentences
    } else {
        &candidates
    };
    let mut selected = source.iter().rev().take(3).cloned().collect::<Vec<_>>();
    selected.reverse();
    let summary = selected
        .join(" ")
        .replace("The user is asking me to ", "I'm working to ")
        .replace("The user is asking to ", "I'm working to ")
        .replace("I need to ", "Next I'll ")
        .replace("Let me ", "I'll ");
    Some(preview(&summary, MAX_SUMMARY_CHARS))
}

fn split_sentences(value: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut start = 0;
    for (index, ch) in value.char_indices() {
        if !matches!(ch, '.' | '!' | '?') {
            continue;
        }
        let end = index + ch.len_utf8();
        let sentence = value[start..end].trim();
        if !sentence.is_empty() {
            sentences.push(sentence.to_string());
        }
        start = end;
    }
    let tail = value[start..].trim();
    if !tail.is_empty() {
        sentences.push(tail.to_string());
    }
    sentences
}

fn looks_like_inferred_user_profile(sentence: &str) -> bool {
    let lower = sentence.to_ascii_lowercase();
    let user_is_profile = lower.contains("the user is ")
        && ![
            "the user is asking",
            "the user is requesting",
            "the user is trying",
            "the user is looking",
            "the user is working",
        ]
        .iter()
        .any(|allowed| lower.contains(allowed));
    user_is_profile
        || [
            "the user appears to be",
            "the user seems to be",
            "the user may be",
            "the user might be",
            "the user's name",
            "the user's identity",
            "the user's occupation",
            "the user's employer",
            "the user's job",
            "the user's role",
            "the user's personal preference",
            "based on the username",
            "based on username",
            "based on the home directory",
            "based on the file path",
            "based on the repository author",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
}

fn parse_json_preview(value: &str, max_chars: usize) -> serde_json::Value {
    serde_json::from_str(value).unwrap_or_else(|_| json!({ "preview": preview(value, max_chars) }))
}

fn display_path(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_string()
}

fn status_needs_finish(status: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    if status == "running" {
        None
    } else {
        Some(chrono::Utc::now())
    }
}

#[cfg(test)]
#[path = "ledger_delivery_tests.rs"]
mod ledger_delivery_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ledger() -> Arc<RunLedger> {
        LedgerEventSink::new(Arc::new(NoopEventSink), "thread-1".into(), "run-1".into()).ledger
    }

    #[test]
    fn a_finished_run_does_not_attest_task_verification() {
        let event = AgentEvent::Done {
            session_id: "synthetic-run".into(),
            content: "Done".into(),
            assistant_message_id: Some("message".into()),
        };
        let payload = event.payload();
        assert_eq!(event.name(), "agent:done");
        assert_eq!(payload["content"], "Done");
        assert!(
            payload.get("verified").is_none(),
            "run termination is not task verification: {payload}"
        );
    }

    #[test]
    fn stored_shell_preview_preserves_diagnostic_tail_and_unicode_bound() {
        let result = format!(
            "exit status 101\n{}\nerror: missing dist/; API mismatch",
            "界".repeat(6_000)
        );
        let stored = tool_result_preview("shell", &result, 320);
        assert_eq!(stored.chars().count(), 4_000);
        assert!(stored.starts_with("exit status 101\n"));
        assert!(stored.contains("middle omitted from stored command preview"));
        assert!(stored.ends_with("error: missing dist/; API mismatch"));
        assert_eq!(tool_result_preview("shell", "a\nb", 320), "a\nb");
        assert_eq!(
            tool_result_preview("inspect", &result, 320).chars().count(),
            320
        );
        let sink = test_ledger();
        let input = json!({"command": format!("cargo test {}", "long_argument ".repeat(40)), "cwd": "/repo/src-tauri"}).to_string();
        let start = sink.to_run_event(&AgentEvent::ToolExecutionStart {
            session_id: "session-1".into(),
            tool_name: "shell".into(),
            tool_input: input.clone(),
        });
        assert_eq!(start.detail["inputPreview"], input);
        let event = AgentEvent::ToolExecutionEnd {
            session_id: "session-1".into(),
            tool_name: "shell".into(),
            result,
            activity: json!({}),
            is_error: true,
            duration_ms: 5,
        };
        assert_eq!(sink.to_run_event(&event).detail["resultPreview"], stored);
        let recorded = sink.to_tool_call(&event, &run_event(2)).unwrap();
        assert_eq!(recorded.output_json.unwrap()["preview"], stored);
    }

    fn run_event(sequence: i64) -> RunEvent {
        RunEvent {
            id: format!("event-{sequence}"),
            run_id: "run-1".to_string(),
            thread_id: "thread-1".to_string(),
            branch_id: Some("branch-1".to_string()),
            sequence,
            event_type: "tool_call".to_string(),
            summary: "tool".to_string(),
            detail: json!({}),
            group_id: None,
            parent_event_id: None,
            started_at: chrono::Utc::now(),
            finished_at: None,
            status: "running".to_string(),
        }
    }

    /// A failed tool call must stay failed in the durable audit. Both phases
    /// of one call write the SAME `tool_calls` row. Even a contradictory
    /// result outcome must not overwrite an already-recorded failure.
    #[test]
    fn a_tool_result_phase_does_not_overwrite_a_failed_status() {
        let sink = test_ledger();
        let started = sink
            .to_tool_call(
                &AgentEvent::ToolExecutionStart {
                    session_id: "session-1".to_string(),
                    tool_name: "shell".to_string(),
                    tool_input: "{\"command\":\"false\"}".to_string(),
                },
                &run_event(1),
            )
            .expect("start");
        let finished = sink
            .to_tool_call(
                &AgentEvent::ToolExecutionEnd {
                    session_id: "session-1".to_string(),
                    tool_name: "shell".to_string(),
                    result: "exit status 1".to_string(),
                    activity: json!({}),
                    is_error: true,
                    duration_ms: 5,
                },
                &run_event(2),
            )
            .expect("finish");
        let recorded = sink
            .to_tool_call(
                &AgentEvent::ToolResult {
                    session_id: "session-1".to_string(),
                    tool_name: "shell".to_string(),
                    result: "exit status 1".to_string(),
                    activity: json!({}),
                    is_error: false,
                    executed: true,
                },
                &run_event(3),
            )
            .expect("result");

        assert_eq!(finished.status, "failed");
        assert_eq!(
            recorded.id, finished.id,
            "both phases must address one tool_calls row for this to matter"
        );
        assert_eq!(
            recorded.status, "failed",
            "the result phase must not report a failed call as complete"
        );
        assert_eq!(started.status, "running");
    }

    /// A successful call is still reported complete — the fix must not make
    /// every result phase pessimistic.
    #[test]
    fn a_tool_result_phase_reports_a_successful_call_as_complete() {
        let sink = test_ledger();
        sink.to_tool_call(
            &AgentEvent::ToolExecutionEnd {
                session_id: "session-1".to_string(),
                tool_name: "search".to_string(),
                result: "3 matches".to_string(),
                activity: json!({}),
                is_error: false,
                duration_ms: 5,
            },
            &run_event(1),
        )
        .expect("finish");
        let recorded = sink
            .to_tool_call(
                &AgentEvent::ToolResult {
                    session_id: "session-1".to_string(),
                    tool_name: "search".to_string(),
                    result: "3 matches".to_string(),
                    activity: json!({}),
                    is_error: false,
                    executed: true,
                },
                &run_event(2),
            )
            .expect("result");

        assert_eq!(recorded.status, "complete");
    }

    #[test]
    fn result_outcome_records_rejections_without_execution_or_text_inference() {
        let sink = test_ledger();
        // A successful read can quote an error. A rejection can contain no
        // conventional error prefix. Only the typed outcome decides status.
        for (index, (result, is_error)) in [
            ("Missing target; use the canonical inspect shape", true),
            ("This model is outside the authorized scope", true),
            ("error: is the literal text read from the document", false),
        ]
        .into_iter()
        .enumerate()
        {
            let prepared = sink
                .to_tool_call(
                    &AgentEvent::ToolCall {
                        session_id: "session-1".into(),
                        tool_name: "inspect".into(),
                        tool_input: "{}".into(),
                    },
                    &run_event(index as i64 * 2 + 1),
                )
                .unwrap();
            let event = AgentEvent::ToolResult {
                session_id: "session-1".into(),
                tool_name: "inspect".into(),
                result: result.into(),
                activity: Value::Null,
                is_error,
                executed: !is_error,
            };
            let status = if is_error { "failed" } else { "complete" };
            let run_input = sink.to_run_event(&event);
            assert_eq!(run_input.status.as_deref(), Some(status));
            assert_eq!(run_input.detail["isError"], is_error);
            assert_eq!(event.payload()["isError"], is_error);
            assert_eq!(event.payload()["executed"], !is_error);
            assert_eq!(run_input.detail["executed"], !is_error);
            let recorded = sink
                .to_tool_call(&event, &run_event(index as i64 * 2 + 2))
                .unwrap();
            assert_eq!(recorded.id, prepared.id);
            assert_eq!(recorded.status, status);
            assert_eq!(recorded.output_json.unwrap()["isError"], is_error);
        }
    }

    /// One user Stop must not be described two contradictory ways in the
    /// ledger. `run_error_terminal_status` finalizes the RUN as "cancelled";
    /// this row used to say "failed", so a stopped run could rehydrate red.
    #[test]
    fn a_user_stop_is_recorded_as_cancelled_not_failed() {
        let sink = test_ledger();
        let recorded = sink.to_run_event(&AgentEvent::RunStopped {
            session_id: "session-1".to_string(),
            reason: "user_stop".to_string(),
            message: "Run stopped by user".to_string(),
        });

        assert_eq!(
            recorded.status.as_deref(),
            Some("cancelled"),
            "a stop is not a failure; the run row says cancelled and this must agree"
        );
    }

    /// Records the names of the events a sink forwards live.
    #[derive(Default)]
    struct LiveEventNames(Mutex<Vec<&'static str>>);

    #[async_trait]
    impl EventSink for LiveEventNames {
        async fn emit(&self, event: AgentEvent) {
            self.0.lock().push(event.name());
        }
    }

    /// A ledger sink over a fresh run in the process-wide test database.
    fn ledger_sink_for_new_run() -> (LedgerEventSink, Arc<LiveEventNames>, String) {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let thread_id = format!("thread-{}", uuid::Uuid::new_v4());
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
            content: "Build the model".into(),
            content_format: None,
            status: None,
            source: "test".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: json!({}),
        })
        .unwrap();
        let run = store::start_run(store::StartRunInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: json!({}),
        })
        .unwrap();
        let live = Arc::new(LiveEventNames::default());
        let sink = LedgerEventSink::new(live.clone(), thread_id, run.id.clone());
        (sink, live, run.id)
    }

    fn terminal_rows(run_id: &str) -> Vec<RunEvent> {
        store::load_run_events(run_id)
            .unwrap()
            .into_iter()
            .filter(|event| event.event_type == "error")
            .collect()
    }

    /// A user stop reaches the sink twice: the loop's RunStopped, then the
    /// host's terminal Error. The ledger keeps one row, cancelled, so a
    /// stopped run never rehydrates as "Run failed"; both events still go
    /// out live, because `agent:error` is what ends the Workroom lane.
    #[tokio::test]
    async fn a_user_stop_writes_one_cancelled_row_and_still_ends_the_lane() {
        use crate::agent::simple_loop::{completion_event, RunOutcome};
        let (sink, live, run_id) = ledger_sink_for_new_run();
        let stopped = RunOutcome::StoppedByUser {
            message: "Run stopped by user".into(),
        };
        sink.emit(AgentEvent::RunStopped {
            session_id: "session-1".into(),
            reason: USER_STOP_REASON.into(),
            message: stopped.message().into(),
        })
        .await;
        sink.emit(completion_event(
            "session-1".into(),
            stopped.message().into(),
            false,
            None,
            stopped.error_code(),
        ))
        .await;

        let rows = terminal_rows(&run_id);
        assert_eq!(rows.len(), 1, "one durable row per stop: {rows:?}");
        assert_eq!(rows[0].summary, "Run stopped");
        assert_eq!(rows[0].status, "cancelled");
        let live = live.0.lock();
        assert!(live.contains(&"agent:run_stopped"));
        assert!(live.contains(&"agent:error"), "{live:?}");
    }

    /// A spend-cap stop reaches the sink once, through the host's terminal
    /// Error with the outcome's code: one failed row that keeps the code,
    /// one live event.
    #[tokio::test]
    async fn a_spend_cap_stop_writes_one_coded_failed_row_and_one_live_error() {
        use crate::agent::simple_loop::{completion_event, RunOutcome};
        for stopped in [
            RunOutcome::BudgetExhausted {
                message: "This run reached its budget cap of $1.00.".into(),
            },
            RunOutcome::BudgetCostUnknown {
                message: "A paid service may have charged an unknown amount.".into(),
            },
        ] {
            let (sink, live, run_id) = ledger_sink_for_new_run();
            sink.emit(completion_event(
                "session-1".into(),
                stopped.message().into(),
                false,
                None,
                stopped.error_code(),
            ))
            .await;

            let rows = terminal_rows(&run_id);
            assert_eq!(rows.len(), 1, "one durable row per budget stop: {rows:?}");
            assert_eq!(rows[0].status, "failed");
            assert_eq!(
                rows[0].detail["errorCode"],
                stopped.error_code().expect("a budget stop has a code")
            );
            let live = live.0.lock();
            assert_eq!(
                live.iter().filter(|name| **name == "agent:error").count(),
                1,
                "{live:?}"
            );
        }
    }

    /// A capped run reaches the sink once, through the host's terminal
    /// Error (the loop emits no RunStopped at the cap): one failed row.
    #[tokio::test]
    async fn a_capped_run_writes_one_incomplete_pause_row() {
        use crate::agent::simple_loop::{completion_event, RunOutcome};
        let (sink, live, run_id) = ledger_sink_for_new_run();
        let capped = RunOutcome::Limited {
            limit: crate::agent::simple_loop::RunLimit::Turns,
            message: "agent did not finish within 100 iterations".into(),
        };
        sink.emit(completion_event(
            "session-1".into(),
            capped.message().into(),
            false,
            None,
            capped.error_code(),
        ))
        .await;

        let rows = terminal_rows(&run_id);
        assert_eq!(rows.len(), 1, "one durable row per cap: {rows:?}");
        assert_eq!(rows[0].summary, "Run paused");
        assert_eq!(rows[0].detail["errorCode"], "max_iterations");
        assert_eq!(rows[0].status, "failed");
        assert_eq!(
            *live.0.lock(),
            vec!["conversation:ledger_event_appended", "agent:error"]
        );
    }

    /// A message sent mid-run is a user message on the thread's branch, in
    /// full, and the run's answer hangs under it: what a reload shows and
    /// what the next run's context reads.
    #[tokio::test]
    async fn a_message_taken_mid_run_is_a_user_message_under_the_run() {
        let (sink, _live, run_id) = ledger_sink_for_new_run();
        let prompt = format!("Use the 2024 figures instead. {}", "x".repeat(400));
        sink.emit(AgentEvent::QueuedMessage {
            session_id: "session-1".into(),
            mode: "steer".into(),
            prompt: prompt.clone(),
        })
        .await;

        let run = store::get_run(&run_id).unwrap().expect("run exists");
        let branch = store::load_active_branch(&run.thread_id, None).unwrap();
        assert_eq!(branch.len(), 2, "{branch:?}");
        let steered = &branch[1];
        assert_eq!(steered.role, "user");
        assert_eq!(steered.content, prompt);
        assert_eq!(steered.source, QUEUED_MESSAGE_SOURCE);
        assert_eq!(steered.run_id.as_deref(), Some(run_id.as_str()));
        assert_eq!(
            steered.parent_message_id.as_deref(),
            Some(branch[0].id.as_str())
        );
        assert_eq!(steered.metadata["queueMode"], "steer");

        let events = store::load_run_events(&run_id).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].detail["messageId"], steered.id.as_str());

        let answer =
            store::persist_final_answer(&run.thread_id, &run_id, "Done with 2024.", &[]).unwrap();
        let branch = store::load_active_branch(&run.thread_id, None).unwrap();
        assert_eq!(
            branch
                .iter()
                .map(|message| message.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                branch[0].id.as_str(),
                steered.id.as_str(),
                answer.message_id.as_str()
            ]
        );
    }

    #[test]
    fn tool_lifecycle_uses_one_stable_tool_call_id() {
        let sink = test_ledger();
        let prepared = sink
            .to_tool_call(
                &AgentEvent::ToolCall {
                    session_id: "session-1".to_string(),
                    tool_name: "file_read".to_string(),
                    tool_input: "{\"path\":\"src/main.ts\"}".to_string(),
                },
                &run_event(1),
            )
            .expect("prepared tool call");
        let started = sink
            .to_tool_call(
                &AgentEvent::ToolExecutionStart {
                    session_id: "session-1".to_string(),
                    tool_name: "file_read".to_string(),
                    tool_input: "{\"path\":\"src/main.ts\"}".to_string(),
                },
                &run_event(2),
            )
            .expect("started tool call");
        let finished = sink
            .to_tool_call(
                &AgentEvent::ToolExecutionEnd {
                    session_id: "session-1".to_string(),
                    tool_name: "file_read".to_string(),
                    result: "ok".to_string(),
                    activity: Value::Null,
                    is_error: false,
                    duration_ms: 12,
                },
                &run_event(3),
            )
            .expect("finished tool call");

        assert_eq!(prepared.id, started.id);
        assert_eq!(started.id, finished.id);

        // The prepare/start phases carry the full parsed input; the finish
        // phase has no input to report and must say so with None rather
        // than a fabricated `{}` that would overwrite the recorded input.
        assert_eq!(prepared.input_json, Some(json!({ "path": "src/main.ts" })));
        assert_eq!(started.input_json, Some(json!({ "path": "src/main.ts" })));
        assert!(finished.input_json.is_none());
        assert!(finished.input_summary.is_none());
    }

    #[test]
    fn metrics_and_approvals_use_first_class_run_event_types() {
        let sink = test_ledger();

        let usage = sink.to_run_event(&AgentEvent::Metrics {
            session_id: "session-1".to_string(),
            model: "gpt-test".to_string(),
            provider_type: "openai".to_string(),
            reasoning_effort: Some(crate::model_catalog::ReasoningEffort::High),
            prompt_tokens: 12,
            completion_tokens: 3,
            total_tokens: 15,
            cached_prompt_tokens: Some(4),
            usage_estimated: false,
            system_tokens_est: 1,
            tool_def_tokens_est: 2,
            history_tokens_est: 3,
            max_context_tokens: 128_000,
            compaction_trigger_tokens: 96_000,
            compaction_trigger_fraction: 0.75,
            tool_evidence_budget_tokens: 48_000,
        });
        let approval = sink.to_run_event(&AgentEvent::ApprovalResolved {
            session_id: "session-1".to_string(),
            tool_name: "shell".to_string(),
            approved: false,
            edited: false,
            reason: Some("no".to_string()),
        });

        assert_eq!(usage.event_type, "model_usage");
        assert_eq!(usage.detail["cachedPromptTokens"], json!(4));
        assert_eq!(usage.detail["reasoningEffort"], json!("high"));
        assert_eq!(usage.detail["toolEvidenceBudgetTokens"], json!(48_000));
        assert_eq!(approval.event_type, "approval_resolved");
        assert_eq!(approval.status.as_deref(), Some("failed"));
        assert_eq!(approval.group_id.as_deref(), Some("run-1:approval:shell"));
    }

    #[test]
    fn completed_model_turn_records_provider_latency() {
        let sink = test_ledger();

        let turn = sink.to_run_event(&AgentEvent::TurnEnd {
            session_id: "session-1".to_string(),
            iteration: 2,
            tool_call_count: 1,
            model_duration_ms: 12_345,
        });

        assert_eq!(turn.event_type, "model_request");
        assert_eq!(turn.detail["modelDurationMs"], 12_345);
    }

    #[test]
    fn reasoning_summary_keeps_work_steps_and_drops_inferred_identity() {
        let summary = summarize_reasoning(
            "The user is Avery Example, a hedge fund manager who wants precise numbers. \
             Based on the username, I may know who this is. \
             I need to inspect the matching customer rows and calculate the total.",
        )
        .expect("work summary");

        assert!(summary.contains("Next I'll inspect the matching customer rows"));
        assert!(!summary.contains("Avery"));
        assert!(!summary.contains("hedge fund"));
        assert!(!summary.contains("username"));
    }

    #[test]
    fn ledger_sink_coalesces_reasoning_fragments_by_model_turn() {
        let sink = test_ledger();

        sink.capture_reasoning_delta(2, "I need to inspect ");
        sink.capture_reasoning_delta(2, "the matching rows.");

        let (reasoning, summary) = sink.take_reasoning(2).expect("captured reasoning");
        assert_eq!(reasoning, "I need to inspect the matching rows.");
        assert_eq!(
            summary.as_deref(),
            Some("Next I'll inspect the matching rows.")
        );
        assert!(sink.take_reasoning(2).is_none());
    }

    #[test]
    fn model_fallback_uses_first_class_run_event_type() {
        let sink = test_ledger();

        let fallback = sink.to_run_event(&AgentEvent::ModelFallback {
            session_id: "session-1".to_string(),
            from_provider_type: "google".to_string(),
            from_model: "gemini-2.5-flash".to_string(),
            to_provider_type: "google".to_string(),
            to_model: "gemini-2.5-flash-lite".to_string(),
            reason: "overloaded".to_string(),
        });

        assert_eq!(fallback.event_type, "model_fallback");
        assert_eq!(fallback.summary, "Switched model to gemini-2.5-flash-lite");
        assert_eq!(
            fallback.group_id.as_deref(),
            Some("run-1:model_fallback:model")
        );
    }

    #[test]
    fn progress_uses_first_class_run_event_type() {
        let sink = test_ledger();

        let progress = sink.to_run_event(&AgentEvent::Progress {
            session_id: "session-1".to_string(),
            phase: "diagnosing".to_string(),
            content: "I found the failing check and I am reading its logs next.".to_string(),
            iteration: 2,
        });

        assert_eq!(progress.event_type, "progress");
        assert_eq!(
            progress.summary,
            "I found the failing check and I am reading its logs next."
        );
        assert_eq!(progress.group_id.as_deref(), Some("run-1:progress:model"));
    }
    #[test]
    fn service_usage_retains_the_same_receipt_live_and_durable_without_model_metrics() {
        let sink = test_ledger();
        for status in ["estimated", "knownNoCharge", "unknown"] {
            let usage=serde_json::from_value(json!({
                "provider":"kimi", "service":"search_pro", "requestId":"request-1",
                "usageStatus":status, "estimatedCostUsd":if status=="unknown" {None} else {Some(0.0)},
                "inputTokens":42, "searchCalls":1,
            })).unwrap();
            let event = AgentEvent::ServiceUsage {
                session_id: "session-1".into(),
                tool_name: "search".into(),
                usage: Box::new(usage),
            };
            assert_eq!(event.name(), "agent:service_usage");
            let live = event.payload();
            let durable = sink.to_run_event(&event);
            assert_eq!(durable.event_type, "service_usage");
            assert_eq!(
                durable.status.as_deref(),
                Some(if status == "unknown" {
                    "warning"
                } else {
                    "complete"
                })
            );
            assert_eq!(durable.detail["usage"], live["usage"]);
            assert!(live.get("promptTokens").is_none());
            assert!(live.get("model").is_none());
        }
    }
}
