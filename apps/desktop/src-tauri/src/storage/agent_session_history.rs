//! Legacy SimpleLoop transcript persistence.
//!
//! Workroom conversation state is owned by the conversation ledger. This
//! module remains for older non-ledger SimpleLoop entry points and for one-time
//! imports of pre-ledger session transcripts into the conversation service.

use crate::llm::Message;
use crate::storage::db::with_db;

/// Replace the entire history for a legacy SimpleLoop session in one atomic
/// write. Ledger-backed Workroom runs must not call this path.
pub fn save_history(
    session_id: &str,
    messages: &[Message],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = now_unix_secs();
    with_db(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM agent_session_history WHERE session_id = ?",
            [session_id],
        )?;
        for (index, message) in messages.iter().enumerate() {
            let message_json = serde_json::to_string(message)?;
            tx.execute(
                "INSERT INTO agent_session_history (session_id, sequence, message_json, created_at)
                 VALUES (?, ?, ?, ?)",
                rusqlite::params![session_id, index as i64, message_json, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
}

/// Load a legacy SimpleLoop session's full history in order. Empty if the
/// session has no legacy transcript.
pub fn load_history(
    session_id: &str,
) -> Result<Vec<Message>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut statement = conn.prepare(
            "SELECT message_json FROM agent_session_history
             WHERE session_id = ? ORDER BY sequence ASC",
        )?;
        let rows = statement.query_map([session_id], |row| {
            let json: String = row.get(0)?;
            Ok(json)
        })?;
        let mut history = Vec::new();
        for row in rows {
            let json = row?;
            history.push(serde_json::from_str(&json)?);
        }
        Ok(history)
    })
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::init_with_connection;
    use rusqlite::Connection;
    use std::sync::Once;

    static INIT: Once = Once::new();

    fn init_test_db() {
        INIT.call_once(|| {
            let conn = Connection::open_in_memory().expect("open in-memory db");
            let _ = init_with_connection(conn);
        });
    }

    #[test]
    fn save_history_replaces_prior_transcript() {
        init_test_db();
        let session_id = format!("test-save-{}", uuid::Uuid::new_v4());

        save_history(&session_id, &[Message::user("old")]).expect("save old history");
        save_history(
            &session_id,
            &[Message::user("new1"), Message::assistant("new2")],
        )
        .expect("replace history");

        let loaded = load_history(&session_id).expect("load history");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].content, "new1");
        assert_eq!(loaded[1].content, "new2");
    }

    #[test]
    fn load_history_returns_empty_for_unknown_session() {
        init_test_db();
        let session_id = format!("test-empty-{}", uuid::Uuid::new_v4());

        let loaded = load_history(&session_id).expect("load missing history");

        assert!(loaded.is_empty());
    }
}
