use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::db;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmProvider {
    #[serde(rename = "type")]
    pub provider_type: String,
    pub model: String,
    pub api_key_id: Option<String>,
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub name: String,
    pub session_type: SessionType,
    pub surface: SessionSurface,
    pub working_directory: Option<String>,
    pub provider: LlmProvider,
    /// The task has a fixed model. Absent on the wire means unpinned.
    #[serde(default)]
    pub provider_pinned: bool,
    /// Explicitly follow the app-wide model, including after the next run.
    #[serde(default)]
    pub provider_follows_app: bool,
    pub status: SessionStatus,
    pub starred: bool,
    pub project_id: Option<String>,
    pub sort_order: i32,
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SessionType {
    Terminal,
    Chat,
    Document,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SessionSurface {
    /// Workroom is the canonical surface. Aliases are compatibility-only for
    /// saved sessions from older Cody/local-coding/KnowledgeLM builds.
    #[serde(
        alias = "cody",
        alias = "local_coding",
        alias = "grounded_research",
        alias = "knowledge",
        alias = "knowledge_lm"
    )]
    Workroom,
    /// The Workbench surface (renamed from Workmate; the alias keeps rows
    /// persisted under the old name readable).
    #[serde(alias = "workmate")]
    Workbench,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Running,
    Waiting,
    Idle,
    /// A terminal session whose command finished. Written by the PTY status
    /// monitor on the frontend; it lived only in the TypeScript union until
    /// 2026-09, so `update_session` — which takes the WHOLE session struct —
    /// failed serde deserialization for any finished session, and renaming or
    /// starring one silently did nothing. The SESSION VOCABULARY LOCK in
    /// `tests/contract_locks.rs` now keeps the two declarations equal.
    Done,
    Error,
}

pub async fn save_session(
    session: &Session,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        // Upsert, never `INSERT OR REPLACE`: with `PRAGMA foreign_keys = ON`,
        // REPLACE deletes the existing row first, cascading away messages,
        // conversations, execution_traces, and file_changes on every rename,
        // star, or activity bump.
        conn.execute(
            "INSERT INTO sessions (
                id, name, session_type, working_directory,
                provider_type, provider_model, provider_api_key_id, provider_base_url,
                status, starred, project_id, sort_order, pinned, surface, created_at, last_activity_at,
                provider_pinned, provider_follows_app
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                session_type = excluded.session_type,
                working_directory = excluded.working_directory,
                provider_type = excluded.provider_type,
                provider_model = excluded.provider_model,
                provider_api_key_id = excluded.provider_api_key_id,
                provider_base_url = excluded.provider_base_url,
                status = excluded.status,
                starred = excluded.starred,
                project_id = excluded.project_id,
                sort_order = excluded.sort_order,
                pinned = excluded.pinned,
                surface = excluded.surface,
                created_at = excluded.created_at,
                last_activity_at = excluded.last_activity_at,
                provider_pinned = excluded.provider_pinned,
                provider_follows_app = excluded.provider_follows_app",
            rusqlite::params![
                session.id,
                session.name,
                serde_json::to_string(&session.session_type)?,
                session.working_directory,
                session.provider.provider_type,
                session.provider.model,
                session.provider.api_key_id,
                session.provider.base_url,
                serde_json::to_string(&session.status)?,
                session.starred as i32,
                session.project_id,
                session.sort_order,
                session.pinned as i32,
                serde_json::to_string(&session.surface)?,
                session.created_at.to_rfc3339(),
                session.last_activity_at.to_rfc3339(),
                session.provider_pinned as i32,
                session.provider_follows_app as i32,
            ],
        )?;
        Ok(())
    })
}

const SESSION_COLUMNS: &str = "id, name, session_type, working_directory,
    provider_type, provider_model, provider_api_key_id, provider_base_url,
    status, starred, project_id, sort_order, pinned, surface, created_at, last_activity_at,
    provider_pinned, provider_follows_app";

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let session_type_str: String = row.get(2)?;
    let status_str: String = row.get(8)?;
    let surface_str: String = row.get(13)?;
    let created_at_str: String = row.get(14)?;
    let last_activity_at_str: String = row.get(15)?;
    let session_type = serde_json::from_str(&session_type_str).unwrap_or(SessionType::Chat);
    Ok(Session {
        id: row.get(0)?,
        name: row.get(1)?,
        surface: parse_surface_value(&surface_str, &session_type),
        session_type,
        working_directory: row.get(3)?,
        provider: LlmProvider {
            provider_type: row.get(4)?,
            model: row.get(5)?,
            api_key_id: row.get(6)?,
            base_url: row.get(7)?,
        },
        provider_pinned: row.get::<_, i32>(16)? != 0,
        provider_follows_app: row.get(17)?,
        status: serde_json::from_str(&status_str).unwrap_or(SessionStatus::Idle),
        starred: row.get::<_, i32>(9)? != 0,
        project_id: row.get(10)?,
        sort_order: row.get(11)?,
        pinned: row.get::<_, i32>(12)? != 0,
        created_at: chrono::DateTime::parse_from_rfc3339(&created_at_str)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now()),
        last_activity_at: chrono::DateTime::parse_from_rfc3339(&last_activity_at_str)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now()),
    })
}

pub async fn get_session(
    session_id: &str,
) -> Result<Option<Session>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let session = conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?"),
                [session_id],
                row_to_session,
            )
            .optional()?;
        Ok(session)
    })
}

pub async fn list_sessions() -> Result<Vec<Session>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions ORDER BY starred DESC, last_activity_at DESC"
        ))?;
        let sessions = stmt
            .query_map([], row_to_session)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(sessions)
    })
}

pub async fn delete_session(
    session_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    remove_session(session_id, None)
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRemoval {
    Archive,
    Purge,
}

pub fn remove_session(
    session_id: &str,
    thread: Option<ThreadRemoval>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| remove_session_conn(conn, session_id, thread, db::app_data_dir().as_deref()))
}

pub(crate) fn remove_session_conn(
    conn: &rusqlite::Connection,
    session_id: &str,
    thread: Option<ThreadRemoval>,
    draft_root: Option<&std::path::Path>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let tx = conn.unchecked_transaction()?;
    // file_changes lost its sessions foreign key in migration 73, so the
    // ON DELETE CASCADE that used to clear these rows is gone with it.
    // Delete them explicitly rather than leaving orphans behind.
    tx.execute(
        "DELETE FROM file_changes WHERE session_id = ?",
        [session_id],
    )?;
    tx.execute("DELETE FROM sessions WHERE id = ?", [session_id])?;
    use crate::conversation::store;
    match thread {
        Some(ThreadRemoval::Archive) => {
            store::archive_thread_conn(&tx, session_id)?;
        }
        Some(ThreadRemoval::Purge) if store::get_thread_conn(&tx, session_id)?.is_some() => {
            store::delete_thread_conn(&tx, session_id, draft_root)?;
        }
        _ => {}
    }
    tx.commit()?;
    Ok(())
}

fn default_surface_for_type(session_type: &SessionType) -> SessionSurface {
    match session_type {
        SessionType::Terminal => SessionSurface::Workroom,
        SessionType::Chat | SessionType::Document => SessionSurface::Workroom,
    }
}

fn parse_surface_value(value: &str, session_type: &SessionType) -> SessionSurface {
    serde_json::from_str(value).unwrap_or_else(|_| match value.trim().trim_matches('"') {
        // Compatibility-only for sessions saved before these modes were folded
        // into Workroom.
        "cody" | "local_coding" | "grounded_research" | "knowledge" | "knowledge_lm" => {
            SessionSurface::Workroom
        }
        "workroom" => SessionSurface::Workroom,
        "workbench" | "workmate" => SessionSurface::Workbench,
        _ => default_surface_for_type(session_type),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, provider_pinned: bool) -> Session {
        let now = chrono::Utc::now();
        Session {
            id: id.to_string(),
            name: "Task".to_string(),
            session_type: SessionType::Chat,
            surface: SessionSurface::Workroom,
            working_directory: None,
            provider: LlmProvider {
                provider_type: "openai".to_string(),
                model: "gpt-5.6-luna".to_string(),
                api_key_id: Some("openai".to_string()),
                base_url: None,
            },
            provider_pinned,
            provider_follows_app: false,
            status: SessionStatus::Idle,
            starred: false,
            project_id: None,
            sort_order: 0,
            pinned: false,
            created_at: now,
            last_activity_at: now,
        }
    }

    /// An explicit pick survives a reload; an unmarked session (any
    /// payload that predates the field) reads as unpinned.
    #[tokio::test]
    async fn explicit_model_pick_survives_a_reload() {
        let _ = db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
        save_session(&task("pinned-task", true)).await.unwrap();
        save_session(&task("default-task", false)).await.unwrap();

        let pinned = get_session("pinned-task").await.unwrap().unwrap();
        assert!(pinned.provider_pinned);
        assert_eq!(pinned.provider.model, "gpt-5.6-luna");
        assert!(
            !get_session("default-task")
                .await
                .unwrap()
                .unwrap()
                .provider_pinned
        );
        let listed = list_sessions().await.unwrap();
        assert!(listed
            .iter()
            .any(|entry| entry.id == "pinned-task" && entry.provider_pinned));

        let mut wire = serde_json::to_value(task("wire-task", true)).unwrap();
        wire.as_object_mut().unwrap().remove("providerPinned");
        wire.as_object_mut().unwrap().remove("providerFollowsApp");
        let legacy: Session = serde_json::from_value(wire).unwrap();
        assert!(!legacy.provider_pinned);
        assert!(!legacy.provider_follows_app);
    }

    #[test]
    fn legacy_persisted_surface_aliases_deserialize_as_workroom() {
        for legacy in [
            "cody",
            "local_coding",
            "grounded_research",
            "knowledge",
            "knowledge_lm",
        ] {
            let json = format!("\"{legacy}\"");
            assert_eq!(
                serde_json::from_str::<SessionSurface>(&json).unwrap(),
                SessionSurface::Workroom
            );
            assert_eq!(
                parse_surface_value(legacy, &SessionType::Chat),
                SessionSurface::Workroom
            );
        }
    }

    #[test]
    fn session_surface_serializes_only_canonical_names() {
        assert_eq!(
            serde_json::to_string(&SessionSurface::Workroom).unwrap(),
            "\"workroom\""
        );
        assert_eq!(
            serde_json::to_string(&SessionSurface::Workbench).unwrap(),
            "\"workbench\""
        );
    }

    #[test]
    fn legacy_workmate_surface_deserializes_as_workbench() {
        assert_eq!(
            serde_json::from_str::<SessionSurface>("\"workmate\"").unwrap(),
            SessionSurface::Workbench
        );
        assert_eq!(
            parse_surface_value("\"workmate\"", &SessionType::Chat),
            SessionSurface::Workbench
        );
    }
}
