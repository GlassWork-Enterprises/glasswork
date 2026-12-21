use serde_json::Value;
use std::error::Error;

use super::ledger::LedgerEvent;

type PayloadResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone)]
pub struct ProjectionEventPayload<'a> {
    event: &'a LedgerEvent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectableRunEvent {
    pub id: String,
    pub run_id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub sequence: i64,
    pub event_type: String,
    pub summary: String,
    pub detail: Value,
    pub group_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: String,
}

impl<'a> ProjectionEventPayload<'a> {
    pub fn new(event: &'a LedgerEvent) -> Self {
        Self { event }
    }

    pub fn raw(&self) -> &Value {
        &self.event.payload
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.raw().get(key)
    }

    pub fn string(&self, key: &str) -> Option<String> {
        self.get(key).and_then(Value::as_str).map(str::to_string)
    }

    pub fn required(&self, key: &str) -> PayloadResult<String> {
        self.string(key)
            .ok_or_else(|| format!("ledger payload missing {key}").into())
    }

    pub fn thread_id(&self) -> String {
        self.string("threadId")
            .unwrap_or_else(|| self.event.thread_id.clone())
    }

    pub fn branch_id(&self) -> Option<String> {
        self.string("branchId")
            .or_else(|| self.event.branch_id.clone())
    }

    pub fn run_id(&self) -> Option<String> {
        self.string("runId").or_else(|| self.event.run_id.clone())
    }

    pub fn required_run_id(&self) -> PayloadResult<String> {
        self.run_id()
            .ok_or_else(|| "ledger payload missing runId".into())
    }

    pub fn required_branch_id(&self) -> PayloadResult<String> {
        self.branch_id()
            .ok_or_else(|| "ledger payload missing branchId".into())
    }

    pub fn timestamp(&self, key: &str) -> String {
        self.string(key)
            .unwrap_or_else(|| self.event.occurred_at.to_rfc3339())
    }

    pub fn bool_value(&self, key: &str) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn run_event(&self) -> Option<ProjectableRunEvent> {
        if self.string("toolCallId").is_some() && self.string("eventType").is_none() {
            return None;
        }

        let event_type = self
            .string("eventType")
            .or_else(|| run_activity_type_from_ledger_event(&self.event.event_type))?;
        let is_run_activity = self.string("eventId").is_some()
            || self.event.event_type.starts_with("run_event.")
            || is_run_activity_ledger_event(&self.event.event_type);
        if !is_run_activity {
            return None;
        }
        let run_id = self.run_id()?;

        Some(ProjectableRunEvent {
            id: self
                .string("eventId")
                .unwrap_or_else(|| self.event.id.clone()),
            run_id,
            thread_id: self.thread_id(),
            branch_id: self.branch_id(),
            sequence: self
                .get("sequence")
                .and_then(Value::as_i64)
                .unwrap_or(self.event.sequence),
            event_type,
            summary: self.string("summary").unwrap_or_default(),
            detail: self
                .get("detail")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default())),
            group_id: self.string("groupId"),
            parent_event_id: self.string("parentEventId"),
            started_at: self.timestamp("startedAt"),
            finished_at: self.string("finishedAt"),
            status: self
                .string("status")
                .or_else(|| self.event.status.clone())
                .unwrap_or_else(|| "complete".to_string()),
        })
    }
}

fn run_activity_type_from_ledger_event(event_type: &str) -> Option<String> {
    if let Some(value) = event_type.strip_prefix("run_event.") {
        return Some(value.to_string());
    }
    match event_type {
        "run.model_request_started" => Some("model_request".to_string()),
        "run.usage_recorded" => Some("model_usage".to_string()),
        "tool_call.started" => Some("tool_call".to_string()),
        "tool_result.appended" => Some("tool_result".to_string()),
        "approval.requested" => Some("approval_requested".to_string()),
        "approval.resolved" => Some("approval_resolved".to_string()),
        "compaction.created" => Some("context_compaction".to_string()),
        "error.observed" => Some("error".to_string()),
        _ => None,
    }
}

fn is_run_activity_ledger_event(event_type: &str) -> bool {
    event_type.starts_with("run_event.")
        || run_activity_type_from_ledger_event(event_type).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    fn ledger_event(event_type: &str, payload: Value) -> LedgerEvent {
        LedgerEvent {
            id: "evt_1".to_string(),
            thread_id: "thread_1".to_string(),
            branch_id: Some("branch_1".to_string()),
            run_id: Some("run_1".to_string()),
            parent_event_id: None,
            causal_event_id: None,
            sequence: 7,
            event_type: event_type.to_string(),
            actor: "agent".to_string(),
            status: Some("complete".to_string()),
            occurred_at: DateTime::parse_from_rfc3339("2026-06-27T12:00:00Z")
                .expect("fixed timestamp")
                .with_timezone(&Utc),
            payload,
            payload_sha256: "sha".to_string(),
            schema_version: 1,
        }
    }

    #[test]
    fn falls_back_to_ledger_envelope_fields() {
        let event = ledger_event("message.appended", serde_json::json!({}));
        let payload = ProjectionEventPayload::new(&event);

        assert_eq!(payload.thread_id(), "thread_1");
        assert_eq!(payload.branch_id().as_deref(), Some("branch_1"));
        assert_eq!(payload.required_run_id().expect("run id"), "run_1");
        assert_eq!(payload.timestamp("createdAt"), "2026-06-27T12:00:00+00:00");
    }

    #[test]
    fn normalizes_legacy_run_event_namespace_payloads() {
        let event = ledger_event(
            "run_event.thinking",
            serde_json::json!({ "summary": "Thinking" }),
        );
        let run_event = ProjectionEventPayload::new(&event)
            .run_event()
            .expect("run event");

        assert_eq!(run_event.id, "evt_1");
        assert_eq!(run_event.sequence, 7);
        assert_eq!(run_event.event_type, "thinking");
        assert_eq!(run_event.started_at, "2026-06-27T12:00:00+00:00");
    }

    #[test]
    fn does_not_treat_tool_call_lifecycle_payloads_as_run_events() {
        let event = ledger_event(
            "tool_call.finished",
            serde_json::json!({
                "toolCallId": "tool_1",
                "eventId": "event_1",
            }),
        );

        assert!(ProjectionEventPayload::new(&event).run_event().is_none());
    }
}
