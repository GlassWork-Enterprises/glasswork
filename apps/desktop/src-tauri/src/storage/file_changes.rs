use serde::{Deserialize, Serialize};

use super::db;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeRecord {
    pub id: i64,
    pub session_id: String,
    pub file_path: String,
    pub change_type: String,
    pub additions: i32,
    pub deletions: i32,
    pub diff_text: Option<String>,
    pub recorded_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeStats {
    pub additions: i32,
    pub deletions: i32,
    pub files_changed: i32,
}

pub fn record_change(
    session_id: &str,
    file_path: &str,
    change_type: &str,
    additions: i32,
    deletions: i32,
    diff_text: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    record_change_with_output(
        session_id,
        file_path,
        change_type,
        additions,
        deletions,
        diff_text,
        None,
    )
}

pub(crate) fn record_change_with_output(
    session_id: &str,
    file_path: &str,
    change_type: &str,
    additions: i32,
    deletions: i32,
    diff_text: Option<&str>,
    output: Option<crate::conversation::store::CreateThreadOutputInput>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        record_change_with_output_conn(
            conn,
            session_id,
            file_path,
            change_type,
            additions,
            deletions,
            diff_text,
            output,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_change_with_output_conn(
    conn: &rusqlite::Connection,
    session_id: &str,
    file_path: &str,
    change_type: &str,
    additions: i32,
    deletions: i32,
    diff_text: Option<&str>,
    output: Option<crate::conversation::store::CreateThreadOutputInput>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    crate::conversation::ledger::with_conversation_savepoint(conn, || {
        conn.execute("INSERT INTO file_changes (session_id,file_path,change_type,additions,deletions,diff_text,recorded_at) VALUES (?,?,?,?,?,?,?)",rusqlite::params![session_id,file_path,change_type,additions,deletions,diff_text,chrono::Utc::now().timestamp()])?;
        if let Some(mut output) = output {
            use rusqlite::OptionalExtension;
            let existing:Option<(String,String)>=conn.query_row("SELECT id,content_json FROM thread_outputs WHERE run_id=? AND path=? AND kind='document' LIMIT 1",rusqlite::params![output.run_id,output.path],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            if let Some((id, content)) = existing {
                let content: serde_json::Value = serde_json::from_str(&content)?;
                if content["metadata"]["source"] != "run_files" {
                    return Ok(());
                }
                output.id = Some(id);
            } else {
                let count: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM thread_outputs WHERE run_id=? AND kind='document'",
                    [&output.run_id],
                    |row| row.get(0),
                )?;
                if count >= crate::conversation::file_outputs::MAX_FILES as i64 {
                    return Ok(());
                }
            }
            crate::conversation::store::create_thread_output_conn(conn, output)?;
        }
        Ok(())
    })
}

/// Delete a session's change rows for one path. Run-finish sweep for
/// files that vanished after being recorded: the transcript's file chips
/// are built from these rows, and a chip must never point at a missing
/// file. Returns the number of rows removed.
pub fn delete_changes_for_path(
    session_id: &str,
    file_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let deleted = conn.execute(
            "DELETE FROM file_changes WHERE session_id = ? AND file_path = ?",
            rusqlite::params![session_id, file_path],
        )?;
        Ok(deleted)
    })
}

pub fn get_changes_for_session(
    session_id: &str,
) -> Result<Vec<FileChangeRecord>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, session_id, file_path, change_type, additions, deletions, diff_text, recorded_at
             FROM file_changes WHERE session_id = ? ORDER BY recorded_at DESC"
        )?;

        let changes = stmt
            .query_map([session_id], |row| {
                Ok(FileChangeRecord {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    file_path: row.get(2)?,
                    change_type: row.get(3)?,
                    additions: row.get(4)?,
                    deletions: row.get(5)?,
                    diff_text: row.get(6)?,
                    recorded_at: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(changes)
    })
}
