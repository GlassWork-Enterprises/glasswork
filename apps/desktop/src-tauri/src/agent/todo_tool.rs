//! TodoWriteTool — built-in tool the agent invokes mid-run to publish
//! a structured task list (Commit 6 of the SDK-ideas push).
//!
//! Adopting the SDK pattern: the agent decomposes a complex task into
//! steps and writes them out via `todo_write`. The host application
//! sees a live "what's the agent doing right now?" view in the UI
//! that updates as each item moves from pending → in_progress →
//! completed.
//!
//! Idempotent: every call replaces the entire list. The agent doesn't
//! patch individual items — it sends the full updated list each time.
//! That keeps the contract simple and makes the trace replayable.
//!
//! Categorised as `Read` so the gate logic doesn't prompt the user
//! every time the agent updates progress. The tool only writes to the
//! `agent_todos` table and emits a Tauri event; it doesn't touch
//! files, send messages, or otherwise affect the world.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter};

use super::tools::{Tool, ToolEffect, ToolOutcome, ToolResult};
use super::types::ToolCategory;
use crate::storage::agent_todos::{save_todos, TodoItem};

pub struct TodoWriteTool {
    app: AppHandle,
    session_id: String,
}

impl TodoWriteTool {
    pub fn new(app: AppHandle, session_id: String) -> Self {
        Self { app, session_id }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTodosEvent {
    pub session_id: String,
    pub todos: Vec<TodoItem>,
}

// The manifest strings live outside the impl so a transcript cassette can
// record this tool's manifest without the app handle `execute` needs.
const TODO_WRITE_DESCRIPTION: &str = "Publish or update the agent's progress checklist for this run. \
     Send the FULL updated list each call (this tool replaces — it does not append). \
     Use it for multi-step tasks so the user sees what's done, what's in progress, and what's pending. \
     Mark exactly ONE todo as in_progress at a time. Update the list in the same turn as your next \
     tool call (tick what just finished, start what comes next); do not spend a turn on todo_write \
     alone, except the final all-complete update before your answer. \
     Skip this tool for trivial single-step requests.";

const TODO_WRITE_SIDE_EFFECTS: &str =
    "Updates the run's progress checklist visible to the user. No external effect.";

fn todo_write_parameters_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "todos": {
                "type": "array",
                "description": "The full updated todo list. Replaces previous content.",
                "items": {
                    "type": "object",
                    "properties": {
                        "content": {
                            "type": "string",
                            "description": "Imperative form, e.g. 'Run tests'."
                        },
                        "activeForm": {
                            "type": "string",
                            "description": "Present-continuous form rendered while in_progress, e.g. 'Running tests'."
                        },
                        "status": {
                            "type": "string",
                            "enum": ["pending", "in_progress", "completed"],
                            "description": "Lifecycle state of this todo."
                        }
                    },
                    "required": ["content", "status"]
                }
            }
        },
        "required": ["todos"]
    })
}

/// `todo_write`'s manifest, built from the same strings and schema the
/// tool presents, for a cassette recorded where no app handle exists.
#[cfg(test)]
pub(crate) fn todo_write_manifest_entry() -> super::types::ToolManifestEntry {
    super::types::ToolManifestEntry {
        name: "todo_write".to_string(),
        category: ToolCategory::Read,
        description: TODO_WRITE_DESCRIPTION.to_string(),
        side_effects: TODO_WRITE_SIDE_EFFECTS.to_string(),
        parameters_schema: todo_write_parameters_schema(),
    }
}

/// App-free execution used by evaluation cassettes. It intentionally omits
/// persistence and UI emission, but preserves production validation, result
/// text, and completion-review evidence.
#[cfg(test)]
pub(crate) fn todo_write_app_free_execute(input: &serde_json::Value) -> ToolResult {
    match parse_todos(input) {
        Ok(items) => ToolResult::ok(summarize(&items)),
        Err(error) => ToolResult::error(error),
    }
}

#[cfg(test)]
pub(crate) fn todo_write_app_free_outcome(input: &serde_json::Value) -> ToolOutcome {
    let items = parse_todos(input).ok();
    ToolOutcome {
        effects: items
            .map(|items| vec![ToolEffect::TaskChecklistUpdated { items }])
            .unwrap_or_default(),
        ..ToolOutcome::default()
    }
}

#[async_trait]
impl Tool for TodoWriteTool {
    fn name(&self) -> &str {
        "todo_write"
    }

    fn description(&self) -> &str {
        TODO_WRITE_DESCRIPTION
    }

    fn category(&self) -> ToolCategory {
        // Read — this tool only mutates a UI-side progress list. It
        // doesn't touch user files, send messages, or have any
        // external effect, so the approval gate should never prompt.
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        TODO_WRITE_SIDE_EFFECTS
    }

    fn parameters_schema(&self) -> serde_json::Value {
        todo_write_parameters_schema()
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let parsed = match parse_todos(&input) {
            Ok(items) => items,
            Err(error) => return ToolResult::error(error),
        };

        // Persist + emit. Persistence first so a Tauri-event-emit
        // failure never silently drops the update.
        if let Err(e) = save_todos(&self.session_id, &parsed) {
            return ToolResult::error(format!("Failed to persist todos: {e}. The progress list was not confirmed saved. Continue the requested work and report progress in text; do not loop on this checklist update."));
        }

        let _ = self.app.emit(
            "agent:todos",
            AgentTodosEvent {
                session_id: self.session_id.clone(),
                todos: parsed.clone(),
            },
        );

        let summary = summarize(&parsed);
        ToolResult::ok(summary)
    }

    fn outcome(&self, input: &serde_json::Value, _result: &ToolResult) -> ToolOutcome {
        // Called only after successful validation and persistence. Failed
        // attempts must not become completion-review evidence.
        let items = parse_todos(input).ok();
        ToolOutcome {
            effects: items
                .map(|items| vec![ToolEffect::TaskChecklistUpdated { items }])
                .unwrap_or_default(),
            ..ToolOutcome::default()
        }
    }
}

fn parse_todos(input: &serde_json::Value) -> Result<Vec<TodoItem>, String> {
    let todos = match input.get("todos").and_then(|v| v.as_array()) {
        Some(arr) => arr,
        None => {
            return Err("Missing 'todos' array in input".to_string());
        }
    };

    let mut parsed: Vec<TodoItem> = Vec::with_capacity(todos.len());
    let mut in_progress_count = 0;
    for (idx, item) in todos.iter().enumerate() {
        let content = match item.get("content").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => {
                return Err(format!(
                    "Todo at index {idx} is missing a non-empty 'content' field"
                ));
            }
        };
        let status = match item.get("status").and_then(|v| v.as_str()) {
            Some(s) if matches!(s, "pending" | "in_progress" | "completed") => s.to_string(),
            Some(other) => {
                return Err(format!(
                        "Todo at index {idx}: status '{other}' must be one of pending|in_progress|completed"
                    ));
            }
            None => {
                return Err(format!("Todo at index {idx} is missing a 'status' field"));
            }
        };
        if status == "in_progress" {
            in_progress_count += 1;
        }
        let active_form = item
            .get("activeForm")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        parsed.push(TodoItem {
            content,
            active_form,
            status,
        });
    }

    if in_progress_count > 1 {
        return Err(format!(
                "{in_progress_count} todos are marked in_progress. Mark exactly one in_progress at a time."
            ));
    }

    Ok(parsed)
}

fn summarize(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "Cleared todo list.".to_string();
    }
    let total = todos.len();
    let completed = todos.iter().filter(|t| t.status == "completed").count();
    let in_progress = todos
        .iter()
        .find(|t| t.status == "in_progress")
        .map(|t| t.active_form.as_deref().unwrap_or(t.content.as_str()))
        .unwrap_or("(none)");
    format!("Updated todos ({completed}/{total} complete). In progress: {in_progress}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_evidence_uses_the_same_normalized_checklist_as_persistence() {
        let items = parse_todos(&json!({"todos":[
            {"content":"  Update model  ","status":"completed","activeForm":42},
            {"content":"Write thesis","status":"pending"}
        ]}))
        .unwrap();
        assert_eq!(items[0].content, "Update model");
        assert_eq!(items[0].active_form, None);
        assert_eq!(items.len(), 2);
        assert!(parse_todos(&json!({"todos":[{"content":" ","status":"completed"}]})).is_err());
    }

    #[test]
    fn summarize_empty() {
        assert_eq!(summarize(&[]), "Cleared todo list.");
    }

    #[test]
    fn summarize_with_in_progress() {
        let todos = vec![
            TodoItem {
                content: "First".into(),
                active_form: Some("Doing first".into()),
                status: "completed".into(),
            },
            TodoItem {
                content: "Second".into(),
                active_form: Some("Doing second".into()),
                status: "in_progress".into(),
            },
            TodoItem {
                content: "Third".into(),
                active_form: None,
                status: "pending".into(),
            },
        ];
        let s = summarize(&todos);
        assert!(s.contains("1/3 complete"));
        assert!(s.contains("Doing second"));
    }
}
