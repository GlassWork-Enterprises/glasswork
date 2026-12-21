use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextLedgerEvent {
    pub id: String,
    pub session_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub surface: String,
    pub event_type: String,
    pub summary: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

pub fn record_event(
    session_id: &str,
    project_id: Option<&str>,
    surface: &str,
    event_type: &str,
    summary: &str,
    payload: serde_json::Value,
) -> Result<ContextLedgerEvent, Box<dyn std::error::Error + Send + Sync>> {
    let event = ContextLedgerEvent {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        project_id: project_id.map(str::to_string),
        surface: surface.to_string(),
        event_type: event_type.to_string(),
        summary: truncate(summary, 1200),
        payload,
        created_at: Utc::now().timestamp(),
    };
    let payload_json = serde_json::to_string(&event.payload)?;

    crate::storage::db::with_db(|conn| {
        conn.execute(
            "INSERT INTO context_ledger_events
                (id, session_id, project_id, surface, event_type, summary, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                event.id,
                event.session_id,
                event.project_id,
                event.surface,
                event.event_type,
                event.summary,
                payload_json,
                event.created_at,
            ],
        )?;
        Ok(())
    })?;

    Ok(event)
}

pub fn recent_for_project(
    project_id: &str,
    limit: i64,
) -> Result<Vec<ContextLedgerEvent>, Box<dyn std::error::Error + Send + Sync>> {
    list_recent("project_id = ?1", project_id, limit)
}

pub fn recent_for_session(
    session_id: &str,
    limit: i64,
) -> Result<Vec<ContextLedgerEvent>, Box<dyn std::error::Error + Send + Sync>> {
    list_recent("session_id = ?1", session_id, limit)
}

fn list_recent(
    predicate: &str,
    value: &str,
    limit: i64,
) -> Result<Vec<ContextLedgerEvent>, Box<dyn std::error::Error + Send + Sync>> {
    crate::storage::db::with_db(|conn| {
        let sql = format!(
            "SELECT id, session_id, project_id, surface, event_type, summary, payload_json, created_at
             FROM context_ledger_events
             WHERE {predicate}
             ORDER BY created_at DESC
             LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![value, limit.max(1)], |row| {
            let payload_json: String = row.get(6)?;
            Ok(ContextLedgerEvent {
                id: row.get(0)?,
                session_id: row.get(1)?,
                project_id: row.get(2)?,
                surface: row.get(3)?,
                event_type: row.get(4)?,
                summary: row.get(5)?,
                payload: serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null),
                created_at: row.get(7)?,
            })
        })?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
    })
}

fn truncate(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let truncated = chars.by_ref().take(max).collect::<String>();
    if chars.next().is_none() {
        value.to_string()
    } else {
        format!("{truncated}...")
    }
}
