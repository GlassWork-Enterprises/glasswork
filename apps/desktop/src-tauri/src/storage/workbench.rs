use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;

use super::db;

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone)]
pub struct WorkbenchSessionWrite {
    pub session: Value,
    pub event_type: String,
    pub actor: String,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetTransferTarget {
    pub model_id: String,
    pub session_id: String,
    pub title: String,
    pub source_path: Option<String>,
    pub sheet_names: Vec<String>,
}

pub fn list_sessions(
    project_id: Option<String>,
    kind: Option<String>,
) -> StorageResult<Vec<Value>> {
    db::with_db(|conn| {
        let mut sessions = Vec::new();
        match (clean_optional(project_id), clean_optional(kind)) {
            (Some(project_id), Some(kind)) => {
                let mut stmt = conn.prepare(
                    "SELECT session_json FROM workbench_sessions
                     WHERE project_id = ?1 AND kind = ?2 AND archived_at IS NULL
                     ORDER BY updated_at DESC, created_at DESC",
                )?;
                let rows =
                    stmt.query_map(params![project_id, kind], |row| row.get::<_, String>(0))?;
                for row in rows {
                    sessions.push(serde_json::from_str(&row?)?);
                }
            }
            (Some(project_id), None) => {
                let mut stmt = conn.prepare(
                    "SELECT session_json FROM workbench_sessions
                     WHERE project_id = ?1 AND archived_at IS NULL
                     ORDER BY updated_at DESC, created_at DESC",
                )?;
                let rows = stmt.query_map(params![project_id], |row| row.get::<_, String>(0))?;
                for row in rows {
                    sessions.push(serde_json::from_str(&row?)?);
                }
            }
            (None, Some(kind)) => {
                let mut stmt = conn.prepare(
                    "SELECT session_json FROM workbench_sessions
                     WHERE kind = ?1 AND archived_at IS NULL
                     ORDER BY updated_at DESC, created_at DESC",
                )?;
                let rows = stmt.query_map(params![kind], |row| row.get::<_, String>(0))?;
                for row in rows {
                    sessions.push(serde_json::from_str(&row?)?);
                }
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT session_json FROM workbench_sessions
                     WHERE archived_at IS NULL
                     ORDER BY updated_at DESC, created_at DESC",
                )?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                for row in rows {
                    sessions.push(serde_json::from_str(&row?)?);
                }
            }
        }
        Ok(sessions)
    })
}

/// Current live Workbench spreadsheet destinations across every project.
/// Session JSON is a presentation snapshot and can hold an older model id;
/// the spreadsheet-model/session link is the authoritative catalogue.
pub fn spreadsheet_transfer_targets(
    excluded_model_id: &str,
) -> StorageResult<Vec<SpreadsheetTransferTarget>> {
    let excluded_model_id = clean_required(excluded_model_id, "excludedModelId")?;
    let (excluded_session_id, rows) = db::with_db(|conn| {
        let excluded_session_id = conn
            .query_row(
                "SELECT session_id FROM spreadsheet_models
                 WHERE id = ?1 AND archived_at IS NULL",
                params![excluded_model_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let mut stmt = conn.prepare(
            "SELECT
                 w.id,
                 w.title,
                 w.source_path,
                 w.session_json,
                 (
                   SELECT m.id
                   FROM spreadsheet_models m
                   WHERE m.session_id = w.id AND m.archived_at IS NULL
                   ORDER BY m.updated_at DESC, m.created_at DESC
                   LIMIT 1
                 )
             FROM workbench_sessions w
             WHERE w.archived_at IS NULL AND w.kind = 'spreadsheet'
             ORDER BY w.updated_at DESC, w.created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        Ok((excluded_session_id, rows.collect::<Result<Vec<_>, _>>()?))
    })?;

    let mut seen_models = HashSet::new();
    let mut targets = Vec::new();
    for (session_id, title, source_path, session_json, linked_model_id) in rows {
        if excluded_session_id.as_deref() == Some(session_id.as_str()) {
            continue;
        }
        let session_model_id =
            serde_json::from_str::<Value>(&session_json)
                .ok()
                .and_then(|session| {
                    session
                        .get("importModel")?
                        .get("spreadsheet")?
                        .get("modelId")?
                        .as_str()
                        .map(str::trim)
                        .filter(|model_id| !model_id.is_empty())
                        .map(ToOwned::to_owned)
                });
        let candidates = [session_model_id, linked_model_id];
        let mut resolved = None;
        for candidate in candidates.into_iter().flatten() {
            if candidate == excluded_model_id || seen_models.contains(&candidate) {
                continue;
            }
            if let Ok(sheet_names) = super::spreadsheet_model::model_sheet_names(&candidate) {
                resolved = Some((candidate, sheet_names));
                break;
            }
        }
        let Some((model_id, sheet_names)) = resolved else {
            continue;
        };
        seen_models.insert(model_id.clone());
        targets.push(SpreadsheetTransferTarget {
            model_id,
            session_id,
            title,
            source_path,
            sheet_names,
        });
    }
    Ok(targets)
}

pub fn get_session(session_id: &str) -> StorageResult<Option<Value>> {
    let session_id = clean_required(session_id, "sessionId")?;
    db::with_db(|conn| {
        let raw = conn
            .query_row(
                "SELECT session_json FROM workbench_sessions WHERE id = ?1 AND archived_at IS NULL",
                params![session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(raw.map(|value| serde_json::from_str(&value)).transpose()?)
    })
}

pub fn delete_session(session_id: &str) -> StorageResult<Value> {
    let session_id = clean_required(session_id, "sessionId")?;
    let session = get_session(&session_id)?
        .ok_or_else(|| format!("Workbench session not found: {session_id}"))?;
    // Delete the durable model before its owner projection. This removes
    // GlassWork's DuckDB/package copies while deliberately preserving the
    // user's original source file.
    super::spreadsheet_model::delete_models_for_session(&session_id)?;
    db::with_db(|conn| {
        conn.execute(
            "DELETE FROM workbench_sessions WHERE id = ?1",
            params![session_id],
        )?;
        Ok(())
    })?;
    Ok(session)
}

/// The session JSON names its project, and the client keeps naming one
/// after it is deleted (Scratchpad included). The column follows the JSON
/// only while that project exists; otherwise it is NULL, as the column's
/// `ON DELETE SET NULL` already left it, and the save still lands.
pub fn upsert_session(write: WorkbenchSessionWrite) -> StorageResult<Value> {
    let id = value_string(&write.session, "id")?;
    let kind = value_string(&write.session, "kind")?;
    let title = value_string(&write.session, "title")?;
    let created_at = value_string(&write.session, "createdAt")?;
    let updated_at = value_string(&write.session, "updatedAt")?;
    let project_id = value_optional_string(&write.session, "projectId");
    let source_path = value_optional_string(&write.session, "sourcePath");
    let event_type = clean_required(&write.event_type, "eventType")?;
    let actor = clean_required(&write.actor, "actor")?;
    let session_json = serde_json::to_string(&write.session)?;
    let payload_json = serde_json::to_string(&write.payload)?;

    db::with_db(|conn| {
        let tx = conn.unchecked_transaction()?;
        // Both rows below reference the project.
        let project_id: Option<String> = match &project_id {
            Some(named) => tx
                .query_row("SELECT id FROM projects WHERE id = ?1", [named], |row| {
                    row.get(0)
                })
                .optional()?,
            None => None,
        };
        tx.execute(
            "INSERT INTO workbench_sessions (
                id, project_id, kind, title, source_path, session_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                project_id = excluded.project_id,
                kind = excluded.kind,
                title = excluded.title,
                source_path = excluded.source_path,
                session_json = excluded.session_json,
                updated_at = excluded.updated_at,
                archived_at = NULL",
            params![
                id,
                project_id,
                kind,
                title,
                source_path,
                session_json,
                created_at,
                updated_at
            ],
        )?;
        let sequence = next_sequence(&tx, &id)?;
        tx.execute(
            "INSERT INTO workbench_events (
                id, session_id, project_id, sequence, event_type, actor, payload_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                format!("workbench_event_{id}_{sequence}"),
                id,
                project_id,
                sequence,
                event_type,
                actor,
                payload_json,
                updated_at
            ],
        )?;
        tx.commit()?;
        Ok(write.session)
    })
}

fn next_sequence(conn: &rusqlite::Connection, session_id: &str) -> StorageResult<i64> {
    let current: Option<i64> = conn
        .query_row(
            "SELECT MAX(sequence) FROM workbench_events WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(current.unwrap_or(0) + 1)
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
}

fn clean_required(value: &str, field: &str) -> StorageResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} is required").into());
    }
    Ok(trimmed.to_string())
}

fn value_string(value: &Value, field: &str) -> StorageResult<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(clean_required_value)
        .transpose()?
        .ok_or_else(|| format!("{field} is required").into())
}

fn value_optional_string(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
}

fn clean_required_value(value: &str) -> StorageResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("required value cannot be empty".into());
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, link_model_to_session, SpreadsheetModelCreateInput,
        SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn model(root: &std::path::Path, title: &str, sheet: &str) -> String {
        create_model(
            root,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: title.to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: sheet.to_string(),
                    rows: vec![vec![title.to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    fn save_session(id: &str, title: &str, model_id: &str, project_id: &str) {
        upsert_session(WorkbenchSessionWrite {
            session: json!({
                "id": id,
                "kind": "spreadsheet",
                "title": title,
                "sourcePath": format!("/tmp/{title}.xlsx"),
                "projectId": project_id,
                "createdAt": "2026-07-23T12:00:00Z",
                "updatedAt": "2026-07-23T12:00:00Z",
                "importModel": {
                    "spreadsheet": { "modelId": model_id }
                }
            }),
            event_type: "workbench.session_updated".to_string(),
            actor: "user".to_string(),
            payload: json!({}),
        })
        .unwrap();
    }

    /// A document outlives its project: saving it after the project is
    /// deleted must not fail a foreign key after the file was written.
    #[test]
    fn a_session_saves_after_its_project_is_deleted() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        // A document session: the test database is shared by the process,
        // and a spreadsheet model would join other tests' catalogues.
        let save = || {
            upsert_session(WorkbenchSessionWrite {
                session: json!({
                    "id": "orphan-session",
                    "kind": "document",
                    "title": "Orphan",
                    "projectId": "doomed",
                    "createdAt": "2026-07-23T12:00:00Z",
                    "updatedAt": "2026-07-23T12:00:00Z",
                }),
                event_type: "workbench.session_updated".to_string(),
                actor: "user".to_string(),
                payload: json!({}),
            })
        };
        let column = || {
            db::with_db(|conn| {
                Ok(conn.query_row(
                    "SELECT project_id FROM workbench_sessions WHERE id = 'orphan-session'",
                    [],
                    |row| row.get::<_, Option<String>>(0),
                )?)
            })
            .unwrap()
        };
        db::with_db(|conn| {
            conn.execute(
                "INSERT INTO projects (id, name, working_directory, created_at, last_activity_at)
                 VALUES ('doomed', 'doomed', ?1, ?2, ?2)",
                params![
                    dir.path().to_string_lossy().as_ref(),
                    "2026-07-23T12:00:00Z"
                ],
            )?;
            Ok(())
        })
        .unwrap();
        save().unwrap();
        assert_eq!(column().as_deref(), Some("doomed"));
        db::with_db(|conn| {
            conn.execute("DELETE FROM projects WHERE id = 'doomed'", [])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(column(), None);
        // The client still sends the deleted project's id.
        save().expect("the save lands with no project");
        assert_eq!(column(), None);
    }

    #[test]
    fn transfer_catalogue_prefers_each_sessions_current_model_and_all_projects() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let source = model(&dir.path().join("source"), "Source", "Source");
        let current = model(&dir.path().join("current"), "Banana", "CurrentData");
        let stale = model(&dir.path().join("stale"), "Banana old", "OldData");
        let csv = model(&dir.path().join("csv"), "Daily treasury", "Rates");
        db::with_db(|conn| {
            for project in ["project-a", "project-b"] {
                conn.execute(
                    "INSERT INTO projects (
                       id, name, working_directory, created_at, last_activity_at
                     ) VALUES (?1, ?1, ?2, ?3, ?3)",
                    params![
                        project,
                        dir.path().to_string_lossy().as_ref(),
                        "2026-07-23T12:00:00Z"
                    ],
                )?;
            }
            Ok(())
        })
        .unwrap();

        // Make the stale model the newest linked fallback. The session JSON
        // still identifies what Workbench is actually displaying.
        save_session(
            "banana-session",
            "Banana_Business_Plan",
            &current,
            "project-a",
        );
        save_session("csv-session", "daily-treasury-rates.csv", &csv, "project-b");
        link_model_to_session(&current, "banana-session", Some("project-a")).unwrap();
        link_model_to_session(&stale, "banana-session", Some("project-a")).unwrap();
        link_model_to_session(&csv, "csv-session", Some("project-b")).unwrap();

        let targets = spreadsheet_transfer_targets(&source).unwrap();
        assert_eq!(targets.len(), 2);
        let banana = targets
            .iter()
            .find(|target| target.title == "Banana_Business_Plan")
            .unwrap();
        assert_eq!(banana.model_id, current);
        assert_eq!(banana.sheet_names, vec!["CurrentData"]);
        let treasury = targets
            .iter()
            .find(|target| target.title == "daily-treasury-rates.csv")
            .unwrap();
        assert_eq!(treasury.sheet_names, vec!["Rates"]);
        assert!(targets.iter().all(|target| target.model_id != stale));
    }
}
