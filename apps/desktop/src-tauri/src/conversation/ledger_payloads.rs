use chrono::{DateTime, Utc};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct MessageAppendedPayload {
    pub message_id: String,
    pub thread_id: String,
    pub project_id: Option<String>,
    pub parent_message_id: Option<String>,
    pub branch_id: Option<String>,
    pub role: String,
    pub mode: String,
    pub content: String,
    pub content_format: String,
    pub status: String,
    pub source: String,
    pub created_at: DateTime<Utc>,
    pub run_id: Option<String>,
    pub retry_of_message_id: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct RunStartedPayload {
    pub run_id: String,
    pub thread_id: String,
    pub project_id: Option<String>,
    pub branch_id: Option<String>,
    pub user_message_id: String,
    pub mode: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub retry_of_run_id: Option<String>,
    pub started_at: DateTime<Utc>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct RunActivityPayload {
    pub event_id: String,
    pub run_id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub sequence: i64,
    pub event_type: String,
    pub summary: String,
    pub detail: Value,
    pub group_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct ThreadOutputPayload {
    pub output_id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub run_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub path: Option<String>,
    pub content: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub fn message_appended(input: MessageAppendedPayload) -> Value {
    json!({
        "messageId": input.message_id,
        "threadId": input.thread_id,
        "projectId": input.project_id,
        "parentMessageId": input.parent_message_id,
        "branchId": input.branch_id,
        "role": input.role,
        "mode": input.mode,
        "contentFormat": input.content_format,
        "content": input.content,
        "status": input.status,
        "source": input.source,
        "createdAt": input.created_at,
        "runId": input.run_id,
        "retryOfMessageId": input.retry_of_message_id,
        "metadata": input.metadata,
    })
}

pub fn run_started(input: RunStartedPayload) -> Value {
    json!({
        "runId": input.run_id,
        "threadId": input.thread_id,
        "projectId": input.project_id,
        "branchId": input.branch_id,
        "userMessageId": input.user_message_id,
        "assistantMessageId": null,
        "mode": input.mode,
        "provider": input.provider,
        "model": input.model,
        "status": "running",
        "startedAt": input.started_at,
        "finishedAt": null,
        "durationMs": null,
        "errorCode": null,
        "errorMessage": null,
        "retryOfRunId": input.retry_of_run_id,
        "contextSnapshotId": null,
        "metadata": input.metadata,
    })
}

pub fn run_activity(input: RunActivityPayload) -> Value {
    json!({
        "eventId": input.event_id,
        "runId": input.run_id,
        "threadId": input.thread_id,
        "branchId": input.branch_id,
        "sequence": input.sequence,
        "eventType": input.event_type,
        "summary": input.summary,
        "detail": input.detail,
        "groupId": input.group_id,
        "parentEventId": input.parent_event_id,
        "startedAt": input.started_at,
        "finishedAt": input.finished_at,
        "status": input.status,
    })
}

pub fn thread_output(input: ThreadOutputPayload) -> Value {
    json!({
        "outputId": input.output_id,
        "threadId": input.thread_id,
        "branchId": input.branch_id,
        "runId": input.run_id,
        "kind": input.kind,
        "title": input.title,
        "status": input.status,
        "path": input.path,
        "content": input.content,
        "createdAt": input.created_at,
        "updatedAt": input.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_time() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-06-27T12:00:00Z")
            .expect("fixed timestamp")
            .with_timezone(&Utc)
    }

    #[test]
    fn message_payload_contains_projection_contract_fields() {
        let payload = message_appended(MessageAppendedPayload {
            message_id: "msg_1".to_string(),
            thread_id: "thread_1".to_string(),
            project_id: None,
            parent_message_id: None,
            branch_id: Some("branch_1".to_string()),
            role: "user".to_string(),
            mode: "work".to_string(),
            content: "Hello".to_string(),
            content_format: "markdown".to_string(),
            status: "complete".to_string(),
            source: "user".to_string(),
            created_at: fixed_time(),
            run_id: None,
            retry_of_message_id: None,
            metadata: json!({}),
        });

        assert_eq!(payload["messageId"], "msg_1");
        assert_eq!(payload["threadId"], "thread_1");
        assert_eq!(payload["branchId"], "branch_1");
        assert_eq!(payload["createdAt"], "2026-06-27T12:00:00Z");
    }

    #[test]
    fn run_activity_payload_contains_run_event_contract_fields() {
        let payload = run_activity(RunActivityPayload {
            event_id: "event_1".to_string(),
            run_id: "run_1".to_string(),
            thread_id: "thread_1".to_string(),
            branch_id: Some("branch_1".to_string()),
            sequence: 1,
            event_type: "thinking".to_string(),
            summary: "Thinking".to_string(),
            detail: json!({ "phase": "context" }),
            group_id: None,
            parent_event_id: None,
            started_at: fixed_time(),
            finished_at: None,
            status: "complete".to_string(),
        });

        assert_eq!(payload["eventId"], "event_1");
        assert_eq!(payload["runId"], "run_1");
        assert_eq!(payload["sequence"], 1);
        assert_eq!(payload["eventType"], "thinking");
        assert_eq!(payload["startedAt"], "2026-06-27T12:00:00Z");
    }

    #[test]
    fn output_payload_contains_output_contract_fields() {
        let payload = thread_output(ThreadOutputPayload {
            output_id: "out_1".to_string(),
            thread_id: "thread_1".to_string(),
            branch_id: Some("branch_1".to_string()),
            run_id: Some("run_1".to_string()),
            kind: "artifact".to_string(),
            title: "Document".to_string(),
            status: "ready".to_string(),
            path: None,
            content: json!({ "ok": true }),
            created_at: fixed_time(),
            updated_at: fixed_time(),
        });

        assert_eq!(payload["outputId"], "out_1");
        assert_eq!(payload["threadId"], "thread_1");
        assert_eq!(payload["createdAt"], "2026-06-27T12:00:00Z");
        assert_eq!(payload["updatedAt"], "2026-06-27T12:00:00Z");
    }
}
