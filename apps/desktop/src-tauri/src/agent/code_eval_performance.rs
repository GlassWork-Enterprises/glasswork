//! Observations, not speed verdicts: correctness is still independently graded.
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Serialize;

use super::event_sink::{AgentEvent, EventSink};

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Performance {
    pub preparation_ms: u64,
    pub run_ms: u64,
    pub grading_ms: u64,
    pub model_ms: u64,
    pub tool_ms: u64,
    pub validation_ms: u64,
    pub after_last_text_edit_ms: Option<u64>,
    pub validation_calls: usize,
    /// A diagnostic hint: shell commands can edit files too. Never a failure by itself.
    pub repeated_validation_without_text_edit: usize,
}

pub(super) struct TimedSink {
    inner: Arc<dyn EventSink>,
    started: Instant,
    observations: Mutex<Vec<(u64, AgentEvent)>>,
}

impl TimedSink {
    pub fn new(inner: Arc<dyn EventSink>) -> Self {
        Self {
            inner,
            started: Instant::now(),
            observations: Mutex::new(Vec::new()),
        }
    }

    pub fn finish(&self, grading_ms: u64) -> Performance {
        summarize(
            &self.observations.lock(),
            self.started.elapsed().as_millis() as u64,
            grading_ms,
        )
    }
}

#[async_trait]
impl EventSink for TimedSink {
    async fn emit(&self, event: AgentEvent) {
        self.observations
            .lock()
            .push((self.started.elapsed().as_millis() as u64, event.clone()));
        self.inner.emit(event).await;
    }

    async fn flush(&self) {
        self.inner.flush().await;
    }
}

fn is_validation(command: &str) -> bool {
    // Conservative, documented hints. Arbitrary wrappers are not inferred.
    let command = command
        .trim()
        .strip_prefix("corepack ")
        .unwrap_or(command.trim());
    [
        "cargo test",
        "cargo check",
        "cargo clippy",
        "cargo fmt",
        "pnpm test",
        "pnpm typecheck",
        "pnpm lint",
        "pnpm build",
        "npm test",
        "npm run test",
        "npm run lint",
        "npm run build",
        "npm run typecheck",
        "python -m unittest",
        "python3 -m unittest",
        "pytest",
        "npx vitest",
    ]
    .iter()
    .any(|prefix| {
        command == *prefix
            || command
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.starts_with(' '))
    })
}

fn summarize(events: &[(u64, AgentEvent)], run_ms: u64, grading_ms: u64) -> Performance {
    let mut result = Performance {
        run_ms,
        grading_ms,
        ..Performance::default()
    };
    let mut seen = HashSet::new();
    let mut validation_active = false;
    for (at, event) in events {
        match event {
            AgentEvent::TurnEnd {
                model_duration_ms, ..
            } => result.model_ms += model_duration_ms,
            AgentEvent::ToolExecutionStart {
                tool_name,
                tool_input,
                ..
            } => {
                validation_active = false;
                if tool_name == "shell" {
                    if let Ok(input) = serde_json::from_str::<serde_json::Value>(tool_input) {
                        if let Some(command) =
                            input["command"].as_str().filter(|text| is_validation(text))
                        {
                            validation_active = true;
                            result.validation_calls += 1;
                            let identity = (
                                command.trim().to_owned(),
                                input["cwd"].as_str().unwrap_or("").to_owned(),
                            );
                            if !seen.insert(identity) {
                                result.repeated_validation_without_text_edit += 1;
                            }
                        }
                    }
                }
            }
            AgentEvent::ToolExecutionEnd {
                tool_name,
                duration_ms,
                is_error,
                ..
            } => {
                result.tool_ms += duration_ms;
                if validation_active {
                    result.validation_ms += duration_ms;
                }
                validation_active = false;
                if tool_name == "text_edit" && !is_error {
                    seen.clear();
                    result.after_last_text_edit_ms = Some(run_ms.saturating_sub(*at));
                }
            }
            _ => {}
        }
    }
    result
}

#[test]
fn distinguishes_repeated_validation_from_validation_after_a_repair() {
    use serde_json::json;
    let start = |command: &str| AgentEvent::ToolExecutionStart {
        session_id: "eval".into(),
        tool_name: "shell".into(),
        tool_input: json!({"command":command}).to_string(),
    };
    let end = |tool: &str, failed: bool| AgentEvent::ToolExecutionEnd {
        session_id: "eval".into(),
        tool_name: tool.into(),
        result: String::new(),
        activity: json!({}),
        is_error: failed,
        duration_ms: 10,
    };
    let events = vec![
        (0, start("cargo test")),
        (10, end("shell", true)),
        (20, start("cargo test")),
        (30, end("shell", true)),
        (40, end("text_edit", false)),
        (50, start("cargo test")),
        (60, end("shell", false)),
    ];
    let stats = summarize(&events, 100, 200);
    assert_eq!(stats.validation_calls, 3);
    assert_eq!(stats.repeated_validation_without_text_edit, 1);
    assert_eq!(stats.validation_ms, 30);
    assert_eq!(stats.tool_ms, 40);
    assert_eq!(stats.after_last_text_edit_ms, Some(60));
    assert_eq!(stats.grading_ms, 200);
    assert!(!is_validation("cargo test-helper"));
}
