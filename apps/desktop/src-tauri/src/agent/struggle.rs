//! Struggle taxonomy classifier — the dogfood loop's metric engine.
//!
//! Mines a captured agent-event stream (`&[AgentEvent]`, e.g. from
//! `transcript::CapturingEventSink`) for the struggle kinds defined in
//! `evals/STRUGGLE_TAXONOMY.md`: escape hatches, tool errors, approval
//! prompts, workaround sequences.
//!
//! Pure function, no I/O, deterministic: the same event stream always
//! yields the same report. The [`classify`] entry point is what the eval
//! runner calls per task × model; the headline number it produces is the
//! **escape-hatch rate** — the fraction of executed tool calls that were
//! generic fallback tools (`python`/`shell`) touching a document where a
//! structured document operation exists.
//!
//! "Touching a document" means the captured tool input NAMES a document
//! path, not that the call modified one: `shell: ls -la report.docx` counts.
//! That is deliberate (the input is all a captured stream proves) but it
//! makes the rate an upper bound on hand-editing, so read the ranked
//! contexts before treating a number as a mandate to build an operation.
//!
//! Two deliberate conservative properties:
//! - An escape hatch needs the `ToolExecutionStart` input to prove the call
//!   touched a document. A stream with ends but no starts undercounts, never
//!   overcounts.
//! - Start/end correlation is a per-tool FIFO. The production loop executes
//!   tool calls sequentially (`simple_loop::execute_tool_call` awaits each
//!   execution), so in practice every end pops its own start.

use std::collections::{HashMap, VecDeque};

use serde::Serialize;

use super::event_sink::AgentEvent;
use super::simple_loop::references_office_document_text;
use super::tool_registry;

/// Task context the runner supplies from the task spec. Kept minimal on
/// purpose: the classifier must not re-derive what the corpus already says.
#[derive(Debug, Clone)]
pub struct TaskContext {
    pub task_id: String,
    pub lane: char,
    pub category: String,
    /// Whether the task's format has structured document operations. An
    /// escape hatch is only meaningful where a structured op exists; a
    /// text-only task must not inflate the rate.
    pub has_structured_doc_ops: bool,
}

/// Deterministic error-class heuristic for `ToolExecutionEnd { is_error:
/// true }`. This is a prefix/substring rule on the error string, not ML —
/// documented here so a misclassification is debuggable, not mysterious.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum ErrorClass {
    Schema,
    Permission,
    Execution,
}

impl ErrorClass {
    fn classify(error_text: &str) -> Self {
        let text = error_text.to_ascii_lowercase();
        if text.contains("schema")
            || text.contains("invalid argument")
            || text.contains("missing required")
        {
            ErrorClass::Schema
        } else if text.contains("denied")
            || text.contains("not allowed")
            || text.contains("approval")
            || text.contains("permission")
        {
            ErrorClass::Permission
        } else {
            ErrorClass::Execution
        }
    }

    /// Deterministic rank for sort tie-breaking: schema errors (the agent
    /// misunderstood the tool) sort before permission, then execution.
    fn rank(self) -> u8 {
        match self {
            ErrorClass::Schema => 0,
            ErrorClass::Permission => 1,
            ErrorClass::Execution => 2,
        }
    }
}

/// One classified struggle, in stream order.
#[derive(Debug, Clone, Serialize)]
pub enum StruggleKind {
    /// A generic fallback tool touched a document where a structured op
    /// exists. `preceding_tools` are the up-to-3 tool calls before it, oldest
    /// first — the context that says *which* operation to build next.
    EscapeHatch {
        tool: String,
        preceding_tools: Vec<String>,
    },
    ToolError {
        tool: String,
        class: ErrorClass,
    },
    ApprovalPrompt {
        tool: String,
    },
    /// ≥3 document-touching generic calls with no successful structured
    /// document *write*: the agent composed by hand what one operation could
    /// do. Same gate as [`StruggleKind::EscapeHatch`], so generic calls that
    /// touch no document never reach here. Reads
    /// (open_docx/inspect_docx/verify_docx_edits) do not silence this.
    WorkaroundSequence {
        tools: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct StruggleEvent {
    /// Index into the source event slice, so a report consumer can pull the
    /// surrounding transcript excerpt for human review.
    pub event_index: usize,
    pub kind: StruggleKind,
}

/// Per task × model metrics. Rates are methods (never stored) so a report
/// can never carry a stale numerator/denominator pair. Lane and category
/// are copied from the [`TaskContext`] so reports can be aggregated per
/// lane without re-joining the corpus. Serializes to JSON for the eval
/// runner's per-run artifacts.
#[derive(Debug, Clone, Default, Serialize)]
pub struct StruggleReport {
    pub task_id: String,
    pub lane: char,
    pub category: String,
    pub total_tool_calls: usize,
    pub escape_hatch_calls: usize,
    pub tool_errors: usize,
    pub approval_prompts: usize,
    /// (tool, class, count), sorted by count desc, tool name, class rank.
    pub errors_by_tool: Vec<(String, ErrorClass, usize)>,
    /// (tool, count), sorted by count desc then tool name.
    pub approvals_by_tool: Vec<(String, usize)>,
    pub workaround_sequences: Vec<Vec<String>>,
    pub events: Vec<StruggleEvent>,
}

impl StruggleReport {
    /// Headline metric: fraction of executed tool calls that escaped to a
    /// generic tool on a document. 0.0 when nothing executed.
    pub fn escape_hatch_rate(&self) -> f64 {
        if self.total_tool_calls == 0 {
            0.0
        } else {
            self.escape_hatch_calls as f64 / self.total_tool_calls as f64
        }
    }

    pub fn tool_error_rate(&self) -> f64 {
        if self.total_tool_calls == 0 {
            0.0
        } else {
            self.tool_errors as f64 / self.total_tool_calls as f64
        }
    }

    pub fn has_escape_hatch(&self) -> bool {
        self.escape_hatch_calls > 0
    }
}

/// Eval-scope document predicate. The runtime office-script nudge
/// (`simple_loop::references_office_document_text`) is deliberately
/// docx/pptx-scoped to its measured failure mode; the eval metric needs the
/// full document scope, so the classifier widens it here and documents the
/// relationship instead of forking a second docx/pptx check.
fn references_task_document(tool_input: &str) -> bool {
    references_office_document_text(tool_input) || {
        let lowered = tool_input.to_ascii_lowercase();
        lowered.contains(".xlsx") || lowered.contains(".xlsm") || lowered.contains(".pdf")
    }
}

/// Classify one captured run. See the module docs for the rules.
pub fn classify(events: &[AgentEvent], ctx: &TaskContext) -> StruggleReport {
    let fallback = tool_registry::fallback_tool_names();
    let document_writes = tool_registry::document_write_tool_names();

    let mut report = StruggleReport {
        task_id: ctx.task_id.clone(),
        lane: ctx.lane,
        category: ctx.category.clone(),
        ..StruggleReport::default()
    };
    // tool_name -> FIFO of serialized inputs from ToolExecutionStart, popped
    // by the matching ToolExecutionEnd.
    let mut pending_inputs: HashMap<String, VecDeque<String>> = HashMap::new();
    // Last executed tool names, oldest first, for escape-hatch context.
    let mut recent_tools: VecDeque<String> = VecDeque::new();
    let mut generic_calls: Vec<String> = Vec::new();
    // A successful structured *write* proves the agent used the typed path.
    // Reads (open_docx/inspect_docx/verify_docx_edits) deliberately do NOT
    // set this: read-structured-then-write-generic is still hand composition.
    let mut structured_write_succeeded = false;
    let mut error_counts: HashMap<(String, ErrorClass), usize> = HashMap::new();
    let mut approval_counts: HashMap<String, usize> = HashMap::new();

    for (index, event) in events.iter().enumerate() {
        match event {
            AgentEvent::ToolExecutionStart {
                tool_name,
                tool_input,
                ..
            } => {
                pending_inputs
                    .entry(tool_name.clone())
                    .or_default()
                    .push_back(tool_input.clone());
            }
            AgentEvent::ToolExecutionEnd {
                tool_name,
                result,
                is_error,
                ..
            } => {
                report.total_tool_calls += 1;
                let input = pending_inputs
                    .get_mut(tool_name)
                    .and_then(VecDeque::pop_front)
                    .unwrap_or_default();

                // One condition, not two. A generic call counts -- as an
                // escape hatch AND toward a workaround sequence -- only when
                // it actually touched a document on a task that HAS
                // structured ops. Counting bare generic calls toward
                // workaround sequences flagged `ls`/`pwd`/`git status` as
                // hand composition and contradicted the rule one line up
                // that a text-only task must not inflate the metric.
                let escaped = fallback.contains(&tool_name.as_str())
                    && ctx.has_structured_doc_ops
                    && references_task_document(&input);
                if escaped {
                    generic_calls.push(tool_name.clone());
                    report.escape_hatch_calls += 1;
                    let preceding = recent_tools.iter().cloned().collect::<Vec<_>>();
                    report.events.push(StruggleEvent {
                        event_index: index,
                        kind: StruggleKind::EscapeHatch {
                            tool: tool_name.clone(),
                            preceding_tools: preceding,
                        },
                    });
                }
                if !is_error && document_writes.contains(&tool_name.as_str()) {
                    structured_write_succeeded = true;
                }
                if *is_error {
                    report.tool_errors += 1;
                    let class = ErrorClass::classify(result);
                    *error_counts.entry((tool_name.clone(), class)).or_insert(0) += 1;
                    report.events.push(StruggleEvent {
                        event_index: index,
                        kind: StruggleKind::ToolError {
                            tool: tool_name.clone(),
                            class,
                        },
                    });
                }

                recent_tools.push_back(tool_name.clone());
                while recent_tools.len() > 3 {
                    recent_tools.pop_front();
                }
            }
            AgentEvent::ApprovalRequested { tool_name, .. } => {
                report.approval_prompts += 1;
                *approval_counts.entry(tool_name.clone()).or_insert(0) += 1;
                report.events.push(StruggleEvent {
                    event_index: index,
                    kind: StruggleKind::ApprovalPrompt {
                        tool: tool_name.clone(),
                    },
                });
            }
            _ => {}
        }
    }

    if generic_calls.len() >= 3 && !structured_write_succeeded {
        report.workaround_sequences.push(generic_calls.clone());
        report.events.push(StruggleEvent {
            event_index: events.len().saturating_sub(1),
            kind: StruggleKind::WorkaroundSequence {
                tools: generic_calls,
            },
        });
    }

    let mut errors: Vec<(String, ErrorClass, usize)> = error_counts
        .into_iter()
        .map(|((tool, class), count)| (tool, class, count))
        .collect();
    errors.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.rank().cmp(&b.1.rank()))
    });
    report.errors_by_tool = errors;

    let mut approvals: Vec<(String, usize)> = approval_counts.into_iter().collect();
    approvals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    report.approvals_by_tool = approvals;

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> TaskContext {
        TaskContext {
            task_id: "xlsx-yoy-01".to_string(),
            lane: 'B',
            category: "formulas".to_string(),
            has_structured_doc_ops: true,
        }
    }

    fn start(tool: &str, input: serde_json::Value) -> AgentEvent {
        AgentEvent::ToolExecutionStart {
            session_id: "s".to_string(),
            tool_name: tool.to_string(),
            tool_input: input.to_string(),
        }
    }

    fn end(tool: &str, ok: bool) -> AgentEvent {
        AgentEvent::ToolExecutionEnd {
            session_id: "s".to_string(),
            tool_name: tool.to_string(),
            result: if ok {
                "ok".to_string()
            } else {
                "error: boom".to_string()
            },
            activity: json!({}),
            is_error: !ok,
            duration_ms: 7,
        }
    }

    fn end_with(tool: &str, result: &str) -> AgentEvent {
        AgentEvent::ToolExecutionEnd {
            session_id: "s".to_string(),
            tool_name: tool.to_string(),
            result: result.to_string(),
            activity: json!({}),
            is_error: true,
            duration_ms: 7,
        }
    }

    #[test]
    fn escape_hatch_counted_with_rate() {
        let events = vec![
            start("spreadsheet_edit", json!({"op": "read"})),
            end("spreadsheet_edit", true),
            start("python", json!({"code": "open('workbook.xlsx')"})),
            end("python", true),
            start("inspect", json!({"path": "notes.txt"})),
            end("inspect", true),
            start("python", json!({"code": "print('hello')"})),
            end("python", true),
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.total_tool_calls, 4);
        assert_eq!(report.escape_hatch_calls, 1);
        assert!((report.escape_hatch_rate() - 0.25).abs() < f64::EPSILON);
        assert!(report.has_escape_hatch());
        match &report.events[0].kind {
            StruggleKind::EscapeHatch {
                tool,
                preceding_tools,
            } => {
                assert_eq!(tool, "python");
                assert_eq!(preceding_tools, &vec!["spreadsheet_edit".to_string()]);
            }
            other => panic!("expected EscapeHatch, got {other:?}"),
        }
    }

    #[test]
    fn escape_hatch_needs_document_reference() {
        // python touching no document is not an escape hatch.
        let events = vec![
            start("python", json!({"code": "print(2 + 2)"})),
            end("python", true),
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.escape_hatch_calls, 0);
        assert_eq!(report.escape_hatch_rate(), 0.0);
    }

    #[test]
    fn escape_hatch_needs_structured_ops() {
        let task = TaskContext {
            has_structured_doc_ops: false,
            ..ctx()
        };
        let events = vec![
            start("python", json!({"code": "open('workbook.xlsx')"})),
            end("python", true),
        ];
        let report = classify(&events, &task);
        assert_eq!(report.escape_hatch_calls, 0);
    }

    #[test]
    fn ends_without_starts_never_overcount() {
        // A truncated stream (ends only) undercounts, never overcounts.
        let events = vec![end("python", true), end("python", true)];
        let report = classify(&events, &ctx());
        assert_eq!(report.total_tool_calls, 2);
        assert_eq!(report.escape_hatch_calls, 0);
    }

    #[test]
    fn empty_stream_has_zero_rates_not_nan() {
        let report = classify(&[], &ctx());
        assert_eq!(report.escape_hatch_rate(), 0.0);
        assert_eq!(report.tool_error_rate(), 0.0);
        assert!(!report.has_escape_hatch());
    }

    #[test]
    fn tool_errors_classified_and_clustered() {
        let events = vec![
            start("spreadsheet_edit", json!({})),
            end_with(
                "spreadsheet_edit",
                "error: schema validation failed: missing required field 'range'",
            ),
            start("spreadsheet_edit", json!({})),
            end_with("spreadsheet_edit", "error: schema mismatch on input"),
            start("shell", json!({"command": "rm -rf /"})),
            end_with("shell", "error: permission denied by policy"),
            start("python", json!({})),
            end_with("python", "error: KeyError: 'foo'"),
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.tool_errors, 4);
        assert!((report.tool_error_rate() - 1.0).abs() < f64::EPSILON);
        assert_eq!(
            report.errors_by_tool,
            vec![
                ("spreadsheet_edit".to_string(), ErrorClass::Schema, 2),
                ("python".to_string(), ErrorClass::Execution, 1),
                ("shell".to_string(), ErrorClass::Permission, 1),
            ]
        );
    }

    #[test]
    fn approval_prompts_counted_per_tool() {
        let events = vec![
            AgentEvent::ApprovalRequested {
                session_id: "s".to_string(),
                tool_name: "shell".to_string(),
                reason: "r".to_string(),
                side_effects: "w".to_string(),
                category: "c".to_string(),
            },
            AgentEvent::ApprovalRequested {
                session_id: "s".to_string(),
                tool_name: "shell".to_string(),
                reason: "r".to_string(),
                side_effects: "w".to_string(),
                category: "c".to_string(),
            },
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.approval_prompts, 2);
        assert_eq!(report.approvals_by_tool, vec![("shell".to_string(), 2)]);
    }

    #[test]
    fn workaround_sequence_needs_three_generic_calls_and_no_doc_tool() {
        let events = vec![
            start("python", json!({"code": "wb = open('book.xlsx')"})),
            end("python", true),
            start("shell", json!({"command": "cp book.xlsx book.bak.xlsx"})),
            end("shell", true),
            start("python", json!({"code": "wb.save('book.xlsx')"})),
            end("python", true),
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.workaround_sequences.len(), 1);
        assert_eq!(
            report.workaround_sequences[0],
            vec![
                "python".to_string(),
                "shell".to_string(),
                "python".to_string()
            ]
        );
    }

    #[test]
    fn workaround_sequence_silenced_by_structured_write() {
        let events = vec![
            start("python", json!({"code": "open('d.docx')"})),
            end("python", true),
            start("shell", json!({"command": "unzip d.docx"})),
            end("shell", true),
            start("apply_docx_edits", json!({"edits": []})),
            end("apply_docx_edits", true),
            start("python", json!({"code": "check('d.docx')"})),
            end("python", true),
        ];
        let report = classify(&events, &ctx());
        assert!(report.workaround_sequences.is_empty());
    }

    #[test]
    fn workaround_sequence_not_silenced_by_structured_read() {
        // Reading via a structured tool but writing via generic tools is
        // still hand composition: only a successful structured *write*
        // silences the workaround rule.
        let events = vec![
            start("open_docx", json!({"path": "d.docx"})),
            end("open_docx", true),
            start("python", json!({"code": "open('d.docx')"})),
            end("python", true),
            start("shell", json!({"command": "unzip d.docx"})),
            end("shell", true),
            start("python", json!({"code": "rezip d.docx"})),
            end("python", true),
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.workaround_sequences.len(), 1);
    }

    #[test]
    fn workaround_sequence_ignores_generic_calls_that_touch_no_document() {
        // Housekeeping is not hand composition. Before the gate was shared
        // with the escape-hatch rule, three `shell` calls like these were
        // reported as a workaround sequence and fed the build-order
        // ranking for new document operations.
        let events = vec![
            start("shell", json!({"command": "ls"})),
            end("shell", true),
            start("shell", json!({"command": "pwd"})),
            end("shell", true),
            start("shell", json!({"command": "git status"})),
            end("shell", true),
        ];
        let report = classify(&events, &ctx());
        assert_eq!(report.total_tool_calls, 3);
        assert_eq!(report.escape_hatch_calls, 0);
        assert!(report.workaround_sequences.is_empty());
    }

    #[test]
    fn registry_groupings_are_disjoint_and_resolve() {
        // Contract lock: the two groupings the metric depends on must not
        // overlap, and every name must be a real registered tool. The write
        // grouping must be a subset of the document grouping.
        let fallback = tool_registry::fallback_tool_names();
        let document = tool_registry::document_tool_names();
        let writes = tool_registry::document_write_tool_names();
        assert!(!fallback.is_empty() && !document.is_empty() && !writes.is_empty());
        for name in fallback.iter().chain(document.iter()).chain(writes.iter()) {
            assert!(
                tool_registry::find_tool(name).is_some(),
                "grouped tool {name} is not in the registry"
            );
        }
        for f in fallback {
            assert!(!document.contains(f), "tool {f} in both groupings");
        }
        for w in writes {
            assert!(
                document.contains(w),
                "write tool {w} missing from document_tool_names"
            );
        }
    }

    #[test]
    fn fallback_names_are_exactly_what_the_runtime_nudge_treats_as_generic() {
        // Contract lock (AGENTS.md: "where two places must agree, a test
        // reads one side and checks the other"). `fallback_tool_names()`
        // claims to be the single owner of this grouping, but
        // `RunToolState::should_nudge_office_script` hard-codes its own
        // `matches!(tool_name, "python" | "shell")`. Nothing but this test
        // stops the two drifting.
        use crate::agent::run_tool_state::RunToolState;
        let fallback = tool_registry::fallback_tool_names();
        for name in fallback {
            // A fresh state per call: the nudge is one-shot per run.
            let state = RunToolState::default();
            assert!(
                state.should_nudge_office_script(name, true, true),
                "{name} is in fallback_tool_names() but the runtime nudge \
                 does not treat it as a generic tool"
            );
        }
        for spec in tool_registry::all_tools() {
            if fallback.contains(&spec.name) {
                continue;
            }
            let state = RunToolState::default();
            assert!(
                !state.should_nudge_office_script(spec.name, true, true),
                "{} is treated as generic by the runtime nudge but is \
                 missing from fallback_tool_names()",
                spec.name
            );
        }
    }

    #[test]
    fn document_write_tools_are_grouped() {
        // Mirror of `document_named_tools_are_grouped` for the write subset.
        // A mutating document tool that never joined
        // document_write_tool_names() would make every run containing it
        // read as a workaround sequence, because only a successful
        // structured WRITE silences that rule. Reads announce themselves in
        // their verb; everything else in the grouping writes.
        const READ_VERBS: &[&str] = &["open", "inspect", "verify", "read", "list"];
        let writes = tool_registry::document_write_tool_names();
        for name in tool_registry::document_tool_names() {
            let is_read = READ_VERBS.iter().any(|verb| name.starts_with(verb));
            assert_eq!(
                writes.contains(name),
                !is_read,
                "{name}: document_write_tool_names() disagrees with the \
                 tool's own verb"
            );
        }
    }

    #[test]
    fn document_named_tools_are_grouped() {
        // Tripwire for the silent-undercount failure mode: a newly added
        // document tool that never joined document_tool_names() would make
        // the metric blind to it. Any registered tool whose name mentions a
        // document surface must be in the document grouping. (A tool can
        // still be legitimately ungrouped — e.g. a future non-document
        // tool — this only constrains document-named ones.)
        let document = tool_registry::document_tool_names();
        const DOCUMENT_HINTS: &[&str] = &["docx", "pptx", "pdf", "spreadsheet", "slide"];
        for spec in tool_registry::all_tools() {
            let name = spec.name;
            if DOCUMENT_HINTS.iter().any(|hint| name.contains(hint)) {
                assert!(
                    document.contains(&name),
                    "document-named tool {name} is not in document_tool_names(); \
                     the escape-hatch metric would undercount it"
                );
            }
        }
    }
}
