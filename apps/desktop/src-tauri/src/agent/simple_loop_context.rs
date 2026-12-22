use crate::agent::compactor::Compactor;
use crate::agent::context_window;
use crate::agent::pinned_constraints::{ConstraintSource, PinnedConstraints};
use crate::agent::simple_loop::{CompactionOutcome, CompactionStrategy};
use crate::agent::{AgentConfig, AgentRunProfile};
use crate::conversation::store::{AppendMessageInput, AppendRunEventInput};
use crate::llm::{ChatClient, Message};
use async_trait::async_trait;
use chrono::Utc;
use std::sync::Arc;

pub(crate) struct SimpleLoopExtensionContext {
    session_id: String,
    project_id: Option<String>,
    surface: &'static str,
    context_ledger_enabled: bool,
    memory_context_enabled: bool,
    work_tree_enabled: bool,
}

impl SimpleLoopExtensionContext {
    pub(crate) fn load(
        session_id: String,
        project_id: Option<String>,
        profile: AgentRunProfile,
        context_compaction_enabled: bool,
    ) -> Self {
        // Context compaction is the `agent.contextCompaction` setting
        // (default on since SL4, 2026-08-10); it gates both the ledger
        // events and the compaction strategy below. Memory context is
        // still unreleased: no bundled extension declares its hook, so
        // it stays off until it earns a setting of its own.
        let context_ledger_enabled = context_compaction_enabled;
        let memory_context_enabled = false;
        let work_tree_enabled = true;

        Self {
            session_id,
            project_id,
            surface: profile.surface_id(),
            context_ledger_enabled,
            memory_context_enabled,
            work_tree_enabled,
        }
    }

    pub(crate) fn add_memory_context(&self, constraints: &mut PinnedConstraints) {
        if !self.memory_context_enabled {
            return;
        }
        if let Some(block) =
            build_memory_context_block(self.project_id.as_deref(), &self.session_id)
        {
            constraints.pin(ConstraintSource::Extension, block);
        }
    }

    pub(crate) fn record_started(&self, original_prompt: &str, config: &AgentConfig) {
        self.record_context_event(
            "run_started",
            original_prompt,
            serde_json::json!({
                "profile": self.surface,
                "model": config.model.clone(),
                "providerType": config.provider_type.clone(),
            }),
        );
    }

    pub(crate) fn record_completed(&self, content: &str) {
        self.record_context_event("run_completed", content, serde_json::json!({ "ok": true }));
    }

    pub(crate) fn record_failed(&self, error: &str) {
        self.record_context_event("run_failed", error, serde_json::json!({ "ok": false }));
    }

    pub(crate) fn remember_completed_task(&self, original_prompt: &str, content: &str) {
        if !self.memory_context_enabled {
            return;
        }
        let Some(project_id) = self.project_id.as_deref() else {
            return;
        };
        if let Err(error) = crate::storage::project_memory::append_recent_task(
            project_id,
            self.surface,
            original_prompt,
            Some(content),
        ) {
            tracing::warn!("failed to append project memory: {error}");
        }
    }

    pub(crate) fn compaction_strategy(
        &self,
        llm: Arc<dyn ChatClient>,
        config: AgentConfig,
    ) -> Option<Arc<dyn CompactionStrategy>> {
        self.context_ledger_enabled.then(|| {
            Arc::new(ContextLedgerCompactionStrategy::new(
                llm,
                config,
                self.session_id.clone(),
                self.project_id.clone(),
                self.surface.to_string(),
                self.work_tree_enabled,
            )) as Arc<dyn CompactionStrategy>
        })
    }

    pub(crate) fn work_tree_enabled(&self) -> bool {
        self.work_tree_enabled
    }

    fn record_context_event(&self, event_type: &str, summary: &str, payload: serde_json::Value) {
        if !self.context_ledger_enabled {
            return;
        }
        if let Err(error) = crate::storage::context_ledger::record_event(
            &self.session_id,
            self.project_id.as_deref(),
            self.surface,
            event_type,
            summary,
            payload,
        ) {
            tracing::warn!("failed to record context ledger event: {error}");
        }
    }
}

struct ContextLedgerCompactionStrategy {
    llm: Arc<dyn ChatClient>,
    config: AgentConfig,
    session_id: String,
    project_id: Option<String>,
    surface: String,
    work_tree_enabled: bool,
    origin_branch_context: Option<String>,
    boundary_parent: parking_lot::Mutex<Option<String>>,
}

impl ContextLedgerCompactionStrategy {
    fn new(
        llm: Arc<dyn ChatClient>,
        config: AgentConfig,
        session_id: String,
        project_id: Option<String>,
        surface: String,
        work_tree_enabled: bool,
    ) -> Self {
        // The project's active leaf can change in a concurrent session. Only the
        // branch the run started on belongs in its later compaction requests.
        let (branch_parent, origin_branch_context) = if work_tree_enabled {
            Self::branch_context(crate::storage::work_tree::WorkTreeScope {
                surface: surface.clone(),
                project_id: project_id.clone(),
                session_id: Some(session_id.clone()),
            })
        } else {
            None
        }
        .unzip();
        Self {
            llm,
            config,
            session_id,
            project_id,
            surface,
            work_tree_enabled,
            origin_branch_context,
            boundary_parent: parking_lot::Mutex::new(branch_parent),
        }
    }
}

#[async_trait]
impl CompactionStrategy for ContextLedgerCompactionStrategy {
    async fn compact(&self, history: &mut Vec<Message>) -> Result<CompactionOutcome, String> {
        if !context_window::should_compact_with_window(
            history,
            &self.config.provider_type,
            &self.config.model,
            self.config.context_window_tokens,
        ) {
            return Ok(self.squash_stale_mid_run(history));
        }
        let before_tokens = context_window::estimate_tokens(history);
        record_context_event(
            &self.session_id,
            self.project_id.as_deref(),
            &self.surface,
            "pre_compact",
            &format!("Compacting {before_tokens} estimated tokens"),
            serde_json::json!({
                "messageCount": history.len(),
                "estimatedTokens": before_tokens,
            }),
        );

        let branch_context = self.origin_branch_context.as_deref();
        let compactor = Compactor::new(
            self.llm.clone(),
            &self.config.provider_type,
            &self.config.model,
            self.config.api_key.as_deref(),
            self.config.base_url.as_deref(),
            self.config.context_window_tokens,
        )
        .with_context_header(branch_context.map(str::to_owned));
        let mut invocations = Vec::new();
        let result = compactor.compact(history, &mut invocations).await;
        if result.compacted {
            record_context_event(
                &self.session_id,
                self.project_id.as_deref(),
                &self.surface,
                "compacted",
                &format!(
                    "Compacted {} messages into {} messages",
                    result.before_count, result.after_count
                ),
                serde_json::json!({
                    "beforeCount": result.before_count,
                    "afterCount": result.after_count,
                    "beforeTokens": result.before_tokens,
                    "afterTokens": result.after_tokens,
                }),
            );
            self.record_conversation_compaction(&result, branch_context, None);
            self.record_work_tree_boundary(&result, branch_context);
        }
        Ok(CompactionOutcome {
            changed: result.compacted,
        })
    }
}

impl ContextLedgerCompactionStrategy {
    /// Mid-run squash: above the history or tool-evidence trigger, clear a useful
    /// batch of stale results while keeping cached prefixes intact between
    /// batches. No LLM call; cleared results retain retrieval and revision
    /// references. Recorded to the ledger and the run's event stream
    /// the same way a clear-only compaction is ("Context pruned").
    fn squash_stale_mid_run(&self, history: &mut [Message]) -> CompactionOutcome {
        if !context_window::should_squash_stale_results_with_budget(
            history,
            &self.config.provider_type,
            &self.config.model,
            self.config.context_window_tokens,
            self.config.tool_evidence_budget_tokens,
        ) {
            return CompactionOutcome { changed: false };
        }
        let before_count = history.len();
        let before_tokens = context_window::estimate_tokens(history);
        let before_evidence_tokens = context_window::estimate_tool_evidence_tokens(history);
        let window = self
            .config
            .context_window_tokens
            .or_else(|| {
                context_window::context_window_tokens(
                    &self.config.provider_type,
                    &self.config.model,
                )
            })
            .unwrap_or(context_window::DEFAULT_CONTEXT_WINDOW_TOKENS);
        let evidence_budget = context_window::tool_evidence_budget_tokens(
            window,
            self.config.tool_evidence_budget_tokens,
        );
        let previous_results: Vec<_> = history
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                message.tool_call_id.as_ref().map(|id| {
                    (
                        index,
                        id.clone(),
                        context_window::is_cleared_tool_result(message),
                    )
                })
            })
            .collect();
        let cleared =
            context_window::clear_stale_tool_results_with_budget(history, evidence_budget);
        let cleared_call_ids: Vec<_> = previous_results
            .into_iter()
            .filter(|(index, _, was_cleared)| {
                !was_cleared && context_window::is_cleared_tool_result(&history[*index])
            })
            .map(|(_, id, _)| id)
            .collect();
        if cleared == 0 {
            return CompactionOutcome { changed: false };
        }
        let after_tokens = context_window::estimate_tokens(history);
        record_context_event(
            &self.session_id,
            self.project_id.as_deref(),
            &self.surface,
            "stale_results_squashed",
            &format!(
                "Squashed {cleared} stale tool result(s) mid-run (~{before_tokens} -> ~{after_tokens} estimated tokens)"
            ),
            serde_json::json!({
                "clearedToolResults": cleared,
                "clearedToolCallIds": cleared_call_ids,
                "toolEvidenceBudgetTokens": evidence_budget,
                "beforeTokens": before_tokens,
                "afterTokens": after_tokens,
                "beforeToolEvidenceTokens": before_evidence_tokens,
                "afterToolEvidenceTokens": context_window::estimate_tool_evidence_tokens(history),
            }),
        );
        let result = crate::agent::compactor::CompactionResult {
            before_count,
            after_count: history.len(),
            before_tokens,
            after_tokens,
            compacted: true,
            cleared_tool_results: cleared,
            summarized_messages: 0,
            summary: None,
        };
        self.record_conversation_compaction(&result, None, Some(&cleared_call_ids));
        CompactionOutcome { changed: true }
    }

    fn branch_context(scope: crate::storage::work_tree::WorkTreeScope) -> Option<(String, String)> {
        let summaries = crate::storage::work_tree::active_branch_summaries(scope, 12).ok()?;
        let leaf = summaries.last()?.id.clone();
        let rows = summaries
            .into_iter()
            .map(|node| {
                let label = node
                    .label
                    .as_deref()
                    .map(|value| format!(" [{value}]"))
                    .unwrap_or_default();
                format!(
                    "- {}{}: {}",
                    node.kind,
                    label,
                    truncate_for_prompt(&node.summary, 220)
                )
            })
            .collect::<Vec<_>>();
        Some((
            leaf,
            format!(
                "Active work-tree branch to preserve while compacting:\n{}",
                rows.join("\n")
            ),
        ))
    }

    fn record_work_tree_boundary(
        &self,
        result: &crate::agent::compactor::CompactionResult,
        branch_context: Option<&str>,
    ) {
        if !self.work_tree_enabled {
            return;
        }
        let summary = format!(
            "Compacted {} messages into {} messages (~{} -> ~{} estimated tokens).",
            result.before_count, result.after_count, result.before_tokens, result.after_tokens
        );
        let body = branch_context
            .map(|context| format!("{summary}\n\n{context}"))
            .unwrap_or_else(|| summary.clone());
        let mut parent = self.boundary_parent.lock();
        match crate::storage::work_tree::record_node_on_session_branch(
            crate::storage::work_tree::WorkTreeNodeInput {
                surface: self.surface.clone(),
                project_id: self.project_id.clone(),
                session_id: Some(self.session_id.clone()),
                parent_id: parent.clone(),
                kind: "context_boundary".to_string(),
                title: Some("Context compacted".to_string()),
                summary: Some(summary),
                body: Some(body),
                label: Some("compacted".to_string()),
                status: Some("ok".to_string()),
                external_id: None,
                metadata: serde_json::json!({
                    "beforeCount": result.before_count,
                    "afterCount": result.after_count,
                    "beforeTokens": result.before_tokens,
                    "afterTokens": result.after_tokens,
                    "source": "context-mode",
                }),
                make_active: true,
            },
        ) {
            Ok(node) => *parent = Some(node.id),
            Err(error) => {
                tracing::debug!("failed to record context boundary work-tree node: {error}")
            }
        }
    }

    fn record_conversation_compaction(
        &self,
        result: &crate::agent::compactor::CompactionResult,
        branch_context: Option<&str>,
        cleared_call_ids: Option<&[String]>,
    ) {
        let (Some(thread_id), Some(run_id)) = (
            self.config.conversation_thread_id.as_deref(),
            self.config.conversation_run_id.as_deref(),
        ) else {
            return;
        };

        let thread = match crate::conversation::store::get_thread(thread_id) {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                tracing::debug!("skipping compaction ledger bridge; thread {thread_id} missing");
                return;
            }
            Err(error) => {
                tracing::warn!("failed to load compaction thread {thread_id}: {error}");
                return;
            }
        };
        let run = match crate::conversation::store::get_run(run_id) {
            Ok(Some(run)) => run,
            Ok(None) => {
                tracing::debug!("skipping compaction ledger bridge; run {run_id} missing");
                return;
            }
            Err(error) => {
                tracing::warn!("failed to load compaction run {run_id}: {error}");
                return;
            }
        };
        if run.thread_id != thread.id {
            tracing::warn!(
                "skipping compaction ledger bridge; run {} belongs to thread {}, not {}",
                run.id,
                run.thread_id,
                thread.id
            );
            return;
        }

        let summary = result
            .summary
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        let mut compaction_message_id: Option<String> = None;
        if let Some(summary) = summary {
            match crate::conversation::store::append_message(AppendMessageInput {
                id: None,
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "system".to_string(),
                mode: run.mode.clone(),
                content: summary.to_string(),
                content_format: None,
                status: Some("complete".to_string()),
                source: "compaction".to_string(),
                created_at: None,
                run_id: Some(run.id.clone()),
                retry_of_message_id: None,
                metadata: serde_json::json!({
                    "strategy": "context_mode_simple_loop_v1",
                    "throughWorkingHistoryMessages": result.before_count,
                    "messagesAfterCompaction": result.after_count,
                    "tokensBefore": result.before_tokens,
                    "tokensAfter": result.after_tokens,
                    "summarizedMessages": result.summarized_messages,
                    "clearedToolResults": result.cleared_tool_results,
                    "branchContextIncluded": branch_context.is_some(),
                }),
            }) {
                Ok(message) => compaction_message_id = Some(message.id),
                Err(error) => {
                    tracing::warn!(
                        target: "simple_loop_context",
                        run_id = %run.id,
                        "failed to append compaction message: {error}"
                    );
                }
            }
        }

        let event_summary = if summary.is_some() {
            "Context compacted"
        } else {
            "Context pruned"
        };
        if let Err(error) = crate::conversation::store::append_run_event(AppendRunEventInput {
            id: None,
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            sequence: None,
            event_type: "context_compaction".to_string(),
            summary: event_summary.to_string(),
            detail: serde_json::json!({
                "beforeCount": result.before_count,
                "afterCount": result.after_count,
                "beforeTokens": result.before_tokens,
                "afterTokens": result.after_tokens,
                "summarizedMessages": result.summarized_messages,
                "clearedToolResults": result.cleared_tool_results,
                "compactionMessageId": compaction_message_id,
                "clearedToolCallIds": cleared_call_ids,
                "branchContextIncluded": branch_context.is_some(),
                "summaryPreview": summary.map(|value| truncate_for_prompt(value, 240)),
            }),
            group_id: Some(format!("{}:context:compaction", run.id)),
            parent_event_id: None,
            started_at: None,
            finished_at: Some(Utc::now()),
            status: Some("complete".to_string()),
        }) {
            tracing::warn!(
                target: "simple_loop_context",
                run_id = %run.id,
                "failed to append compaction run event: {error}"
            );
        }
    }
}

fn build_memory_context_block(project_id: Option<&str>, session_id: &str) -> Option<String> {
    let mut parts = Vec::new();

    let mut memory_manager = crate::memory::MemoryManager::new();
    let memory = memory_manager.prompt_string();
    if !memory.trim().is_empty() {
        parts.push(memory.trim().to_string());
    }

    if let Some(project_id) = project_id {
        if let Ok(tasks) = crate::storage::project_memory::recent_tasks(project_id) {
            if !tasks.is_empty() {
                let rows = tasks
                    .into_iter()
                    .take(6)
                    .filter_map(|item| {
                        let request = item.get("request")?.as_str().unwrap_or("").trim();
                        if request.is_empty() {
                            return None;
                        }
                        let summary = item
                            .get("summary")
                            .and_then(|value| value.as_str())
                            .unwrap_or("");
                        Some(format!(
                            "- {}{}",
                            truncate_for_prompt(request, 220),
                            if summary.is_empty() {
                                String::new()
                            } else {
                                format!(" -> {}", truncate_for_prompt(summary, 260))
                            }
                        ))
                    })
                    .collect::<Vec<_>>();
                if !rows.is_empty() {
                    parts.push(format!("[Recent project tasks]\n{}", rows.join("\n")));
                }
            }
        }
        if let Ok(events) = crate::storage::context_ledger::recent_for_project(project_id, 8) {
            let rows = events
                .into_iter()
                .filter(|event| matches!(event.event_type.as_str(), "run_completed" | "compacted"))
                .map(|event| {
                    format!(
                        "- {}: {}",
                        event.event_type,
                        truncate_for_prompt(&event.summary, 260)
                    )
                })
                .collect::<Vec<_>>();
            if !rows.is_empty() {
                parts.push(format!("[Context ledger]\n{}", rows.join("\n")));
            }
        }
    } else if let Ok(events) = crate::storage::context_ledger::recent_for_session(session_id, 4) {
        let rows = events
            .into_iter()
            .filter(|event| event.event_type == "run_completed")
            .map(|event| format!("- {}", truncate_for_prompt(&event.summary, 260)))
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            parts.push(format!("[Recent session context]\n{}", rows.join("\n")));
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(format!(
            "Memory Context extension:\nUse this as background context when relevant, but do not invent facts from it:\n\n{}",
            parts.join("\n\n")
        ))
    }
}

fn record_context_event(
    session_id: &str,
    project_id: Option<&str>,
    surface: &str,
    event_type: &str,
    summary: &str,
    payload: serde_json::Value,
) {
    if let Err(error) = crate::storage::context_ledger::record_event(
        session_id, project_id, surface, event_type, summary, payload,
    ) {
        tracing::warn!("failed to record context ledger event: {error}");
    }
}

fn truncate_for_prompt(value: &str, max: usize) -> String {
    let trimmed = value.trim();
    let mut chars = trimmed.chars();
    let truncated = chars.by_ref().take(max).collect::<String>();
    if chars.next().is_none() {
        trimmed.to_string()
    } else {
        format!("{truncated}...")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::compactor::is_compaction_summary;
    use crate::llm::{ChatResponse, ToolDefinition};
    use parking_lot::Mutex;

    /// Summarizer stub standing in for the cheap-tier model: records every
    /// request so the test can assert what the compactor sent, and answers
    /// with a fixed summary.
    struct RecordingSummarizer {
        calls: Mutex<Vec<Vec<Message>>>,
    }

    #[async_trait]
    impl ChatClient for RecordingSummarizer {
        async fn chat(
            &self,
            _target: crate::llm::ModelTarget<'_>,
            messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            self.calls.lock().push(messages);
            Ok(ChatResponse {
                output_limit_reached: false,
                content: "tl;dr: ledger batches read and projections drafted.\n\
                          - Claimed projected total 4.2M (unverified)."
                    .to_string(),
                model: "test-summarizer".to_string(),
                usage: None,
                tool_calls: None,
                fallback: None,
                reasoning_details: None,
            })
        }
    }

    fn test_config() -> AgentConfig {
        AgentConfig {
            provider_type: "ollama".to_string(),
            model: "test-model".to_string(),
            // 60k window → 36k-token compaction trigger, 18k squash line.
            context_window_tokens: Some(60_000),
            ..AgentConfig::default()
        }
    }

    #[tokio::test]
    async fn compaction_uses_the_branch_captured_before_another_session_advances() {
        use crate::storage::work_tree::{load_tree, record_node, WorkTreeNodeInput, WorkTreeScope};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let project_id = format!("ctx-project-{}", uuid::Uuid::new_v4());
        let record = |session: &str, summary: &str| {
            record_node(WorkTreeNodeInput {
                surface: "workroom".into(),
                project_id: Some(project_id.clone()),
                session_id: Some(session.into()),
                kind: "user_prompt".into(),
                parent_id: None,
                title: None,
                summary: Some(summary.into()),
                body: None,
                label: None,
                status: None,
                external_id: None,
                metadata: serde_json::json!({}),
                make_active: true,
            })
            .unwrap()
        };
        let origin = record("origin", "Keep the quarterly comparison");
        let llm = Arc::new(RecordingSummarizer {
            calls: Mutex::new(Vec::new()),
        });
        let mut config = test_config();
        config.context_window_tokens = Some(4_000);
        let strategy = ContextLedgerCompactionStrategy::new(
            llm.clone(),
            config,
            "origin".into(),
            Some(project_id.clone()),
            "workroom".into(),
            true,
        );
        let load = || {
            load_tree(WorkTreeScope {
                surface: "workroom".into(),
                project_id: Some(project_id.clone()),
                session_id: None,
            })
            .unwrap()
        };
        let history = || {
            (0..40)
                .map(|i| Message::user(format!("turn {i} {}", "quarter ".repeat(140))))
                .collect::<Vec<_>>()
        };

        let own_step = record("origin", "Original run continued");
        assert!(strategy.compact(&mut history()).await.unwrap().changed);
        let snapshot = load();
        let first = &snapshot.nodes[0].children[0].children[0];
        assert_eq!(first.kind, "context_boundary");
        assert_eq!(first.parent_id.as_deref(), Some(own_step.id.as_str()));
        assert_eq!(snapshot.active_node_id.as_deref(), Some(first.id.as_str()));

        let foreign = record("other", "UNRELATED_BRANCH_SENTINEL");
        assert!(strategy.compact(&mut history()).await.unwrap().changed);
        let tree = load();
        assert_eq!(tree.nodes[0].id, origin.id);
        assert_eq!(tree.active_node_id.as_deref(), Some(foreign.id.as_str()));
        let children = &tree.nodes[0].children[0].children[0].children;
        let second = children
            .iter()
            .find(|node| node.kind == "context_boundary")
            .unwrap();
        assert_eq!(second.parent_id.as_deref(), Some(first.id.as_str()));
        assert_eq!(second.session_id.as_deref(), Some("origin"));
        assert!(second.body.contains("Keep the quarterly comparison"));
        assert!(!second.body.contains("UNRELATED_BRANCH_SENTINEL"));
        assert!(children
            .iter()
            .find(|node| node.id == foreign.id)
            .unwrap()
            .children
            .is_empty());

        let calls = llm.calls.lock();
        assert_eq!(calls.len(), 2);
        for call in calls.iter() {
            assert!(call[1].content.contains("Keep the quarterly comparison"));
            assert!(!call[1].content.contains("UNRELATED_BRANCH_SENTINEL"));
        }
    }

    #[test]
    fn disabled_setting_produces_no_strategy_and_records_nothing() {
        let context = SimpleLoopExtensionContext::load(
            "ctx-disabled".to_string(),
            None,
            AgentRunProfile::Workroom,
            false,
        );
        let llm = Arc::new(RecordingSummarizer {
            calls: Mutex::new(Vec::new()),
        });
        assert!(context
            .compaction_strategy(llm as Arc<dyn ChatClient>, test_config())
            .is_none());
    }

    /// Individually bounded results must not accumulate toward a huge model
    /// window before any pruning. No private workbook or provider call needed.
    #[tokio::test]
    async fn cumulative_tool_evidence_is_bounded_below_large_model_window() {
        let llm = Arc::new(RecordingSummarizer {
            calls: Mutex::new(Vec::new()),
        });
        let config = AgentConfig {
            context_window_tokens: Some(1_000_000),
            ..test_config()
        };
        let strategy = ContextLedgerCompactionStrategy::new(
            llm.clone(),
            config,
            "ctx-evidence-budget".into(),
            None,
            "workroom".into(),
            false,
        );
        let mut history = vec![Message::user(
            "Audit the synthetic records; disclose uncertainty.",
        )];
        let mut unpruned = history.clone();
        let mut pruned_request_tokens = 0;
        let mut unpruned_request_tokens = 0;
        let mut rewrites = 0;
        let mut peak_evidence = 0;
        let mut baseline_peak_evidence = 0;
        let mut cumulative_evidence = 0;
        let mut baseline_cumulative_evidence = 0;
        for turn in 0..63 {
            let body = serde_json::json!({
                "modelId":"synthetic", "ledgerSeq":turn, "snapshotId":"snapshot",
                "resultHandle":format!("trh_{turn}"), "complete":false,
                "rows":["x".repeat(12_000)]
            })
            .to_string();
            let messages = [
                Message::assistant(format!("Inspect batch {turn}")),
                Message::tool_result(format!("call-{turn}"), body),
            ];
            history.extend(messages.iter().cloned());
            unpruned.extend(messages);
            let tail_before = serde_json::to_value(
                &history[history
                    .len()
                    .saturating_sub(context_window::PROTECT_RECENT_MESSAGES)..],
            )
            .unwrap();
            rewrites += usize::from(strategy.compact(&mut history).await.unwrap().changed);
            assert_eq!(
                serde_json::to_value(
                    &history[history
                        .len()
                        .saturating_sub(context_window::PROTECT_RECENT_MESSAGES)..]
                )
                .unwrap(),
                tail_before
            );
            assert_eq!(history[0].content, unpruned[0].content);
            let evidence = context_window::estimate_tool_evidence_tokens(&history);
            let baseline_evidence = context_window::estimate_tool_evidence_tokens(&unpruned);
            peak_evidence = peak_evidence.max(evidence);
            baseline_peak_evidence = baseline_peak_evidence.max(baseline_evidence);
            cumulative_evidence += evidence;
            baseline_cumulative_evidence += baseline_evidence;
            pruned_request_tokens += context_window::estimate_tokens(&history);
            unpruned_request_tokens += context_window::estimate_tokens(&unpruned);
            // The former window-only policy does not prune this trajectory.
            assert!(
                context_window::estimate_tokens(&unpruned)
                    < context_window::compaction_trigger_tokens(1_000_000) as usize / 2
            );
        }
        assert!(
            rewrites > 0 && rewrites < 15,
            "batched rewrites: {rewrites}"
        );
        assert!(
            peak_evidence < 70_000,
            "retained tool evidence: {peak_evidence}"
        );
        assert!(pruned_request_tokens * 2 < unpruned_request_tokens);
        assert!(llm.calls.lock().is_empty(), "no summarizer required");
        for (turn, message) in history
            .iter()
            .filter(|m| matches!(m.role, crate::llm::MessageRole::Tool))
            .enumerate()
        {
            assert!(message
                .content
                .contains(&format!("\"resultHandle\":\"trh_{turn}\"")));
            assert!(message.content.contains(&format!("\"ledgerSeq\":{turn}")));
            assert!(message.content.contains("\"snapshotId\":\"snapshot\""));
            assert!(message.content.contains("\"complete\":false"));
        }
        eprintln!("63-result synthetic replay: cumulative request estimates {unpruned_request_tokens} -> {pruned_request_tokens}; cumulative evidence {baseline_cumulative_evidence} -> {cumulative_evidence}; peak evidence {baseline_peak_evidence} -> {peak_evidence}; {rewrites} prefix rewrites; 63 original handle/version references retained; 0 summarizer calls");
    }

    /// Compare the production strategy against the former per-turn policy.
    /// An unchanged previous request is eligible for the rolling history cache;
    /// this measures prefix preservation, not a provider's billed cache hit rate.
    #[tokio::test]
    async fn stale_squash_batches_preserve_previous_request_prefixes() {
        let llm = Arc::new(RecordingSummarizer {
            calls: Mutex::new(Vec::new()),
        });
        let strategy = ContextLedgerCompactionStrategy::new(
            llm.clone(),
            test_config(),
            "ctx-cache-batches".into(),
            None,
            "workroom".into(),
            false,
        );
        let mut history = vec![Message::user("p".repeat(72_000))];
        let mut legacy = history.clone();
        let mut batch_rewrites = 0;
        let mut legacy_rewrites = 0;
        let mut preserved_after_first_batch = 0;
        let mut batch_seen = false;
        for turn in 0..50 {
            let prefix = serde_json::to_value(&history).expect("serialize history");
            let prefix_len = history.len();
            let turn_messages = [
                Message::assistant(format!("batch {turn}")),
                Message::tool_result(format!("call-{turn}"), "x".repeat(3_000)),
            ];
            history.extend(turn_messages.iter().cloned());
            legacy.extend(turn_messages);
            if context_window::estimate_tokens(&legacy)
                >= context_window::compaction_trigger_tokens(60_000) as usize / 2
                && context_window::clear_stale_tool_results(&mut legacy) > 0
            {
                legacy_rewrites += 1;
            }
            let outcome = strategy.compact(&mut history).await.expect("compact");
            if outcome.changed {
                batch_rewrites += 1;
                batch_seen = true;
            } else if batch_seen {
                assert_eq!(
                    serde_json::to_value(&history[..prefix_len]).unwrap(),
                    prefix
                );
                preserved_after_first_batch += 1;
            }
            assert!(!context_window::should_compact_with_window(
                &history,
                "ollama",
                "test-model",
                Some(60_000),
            ));
            assert!(history
                .iter()
                .rev()
                .take(context_window::PROTECT_RECENT_MESSAGES)
                .all(|message| !message.content.contains("[tool result cleared")));
        }
        assert_eq!(legacy_rewrites, 45);
        assert_eq!(batch_rewrites, 9);
        assert_eq!(preserved_after_first_batch, 32);
        assert!(
            llm.calls.lock().is_empty(),
            "batching must not add summarizer calls"
        );
        eprintln!("50-turn context replay: prefix rewrites {legacy_rewrites} -> {batch_rewrites}; {preserved_after_first_batch} unchanged prefixes after the first batch; 0 summarizer calls");
    }

    /// The SL4 long-run exercise: drive the real strategy the way the loop
    /// does — one `compact()` per turn — through a tool-heavy stretch and
    /// then a prose-heavy stretch, and assert the full ladder: mid-run
    /// stale-result squashing first, LLM summarization at the trigger,
    /// head/tail preservation, and ledger events for every rung.
    #[tokio::test]
    async fn long_run_squashes_stale_results_then_compacts_with_summary() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().expect("in-memory sqlite"),
        );
        let session_id = "ctx-long-run-exercise".to_string();
        let llm = Arc::new(RecordingSummarizer {
            calls: Mutex::new(Vec::new()),
        });
        let context = SimpleLoopExtensionContext::load(
            session_id.clone(),
            None,
            AgentRunProfile::Workroom,
            true,
        );
        let strategy = context
            .compaction_strategy(llm.clone() as Arc<dyn ChatClient>, test_config())
            .expect("enabled setting yields a strategy");

        let task = "Build the projection workbook from the ledger.";
        let system = "You are GlassWork.";
        let mut history = vec![Message::system(system), Message::user(task)];

        // Phase 1 — tool-heavy turns (~2k tokens of tool output each).
        // The squash line (18k tokens) is crossed around turn 9; stale
        // results must start clearing well before the 36k trigger.
        let mut squash_seen = false;
        for turn in 0..14 {
            history.push(Message::assistant(format!("reading batch {turn}")));
            history.push(Message::tool_result_with_name(
                format!("call-{turn}"),
                "file_read".to_string(),
                format!("ledger rows {turn}: {}", "x".repeat(8_000)),
            ));
            let outcome = strategy.compact(&mut history).await.expect("compact");
            squash_seen |= outcome.changed;
        }
        assert!(squash_seen, "mid-run squash never fired");
        assert!(
            llm.calls.lock().is_empty(),
            "squashing must not spend a summarizer call"
        );
        assert!(
            history
                .iter()
                .any(|m| m.content.contains("[tool result cleared to save context")),
            "stale tool results were not cleared"
        );
        assert!(!history.iter().any(is_compaction_summary));
        // The protected recent window stays verbatim.
        assert!(history
            .iter()
            .rev()
            .take(context_window::PROTECT_RECENT_MESSAGES)
            .all(|m| !m.content.contains("[tool result cleared")));

        // Phase 2 — prose-heavy turns the squash cannot shrink. The
        // history must eventually cross the trigger and summarize.
        let mut compacted_at_turn = None;
        for turn in 0..30 {
            history.push(Message::assistant(format!(
                "analysis {turn}: {}",
                "y".repeat(8_000)
            )));
            strategy.compact(&mut history).await.expect("compact");
            if !llm.calls.lock().is_empty() {
                compacted_at_turn = Some(turn);
                break;
            }
        }
        compacted_at_turn.expect("summary compaction never fired on a growing history");

        // Head preserved verbatim, summary spliced directly after it.
        // The loop's real shape, [system, user]: the head keeps the request
        // (R31) and the summary follows it.
        assert_eq!(history[0].content, system);
        assert_eq!(history[1].content, task);
        assert!(is_compaction_summary(&history[2]));
        assert!(history[2].content.contains("(unverified)"));
        // The compacted history is back under the trigger, so the run
        // keeps going instead of thrashing.
        assert!(!context_window::should_compact_with_window(
            &history,
            "ollama",
            "test-model",
            Some(60_000),
        ));

        // The summarizer was driven with the provenance rule and the
        // actual transcript.
        {
            let calls = llm.calls.lock();
            let request = &calls[0];
            assert!(request[0].content.contains("(unverified)"));
            assert!(request[1].content.contains("<transcript>"));
        }

        // Every rung reached the context ledger.
        let events = crate::storage::context_ledger::recent_for_session(&session_id, 50)
            .expect("ledger query");
        let types: std::collections::HashSet<&str> = events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        for expected in ["stale_results_squashed", "pre_compact", "compacted"] {
            assert!(types.contains(expected), "missing ledger event {expected}");
        }
    }
}
