use super::db::with_db;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMemoryEntry {
    pub project_id: String,
    pub key: String,
    pub value: serde_json::Value,
    pub updated_at: i64,
}

const MAX_RECENT_TASKS: usize = 12;

pub fn get(
    project_id: &str,
    key: &str,
) -> Result<Option<serde_json::Value>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let value: Option<String> = conn
            .query_row(
                "SELECT value_json FROM project_memory WHERE project_id = ?1 AND key = ?2",
                rusqlite::params![project_id, key],
                |row| row.get(0),
            )
            .ok();
        Ok(value.as_deref().and_then(|v| serde_json::from_str(v).ok()))
    })
}

pub fn set(
    project_id: &str,
    key: &str,
    value: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = chrono::Utc::now().timestamp();
    let value_json = serde_json::to_string(value)?;
    with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO project_memory (project_id, key, value_json, updated_at) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![project_id, key, value_json, now],
        )?;
        Ok(())
    })
}

/// Append a recent-task entry with a small ring buffer behavior. Used by
/// the cross-surface memory carryover so a routed Workroom → Workroom run
/// can see what came before.
pub fn append_recent_task(
    project_id: &str,
    surface: &str,
    request: &str,
    final_output: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut existing = match get(project_id, "recent_tasks")? {
        Some(serde_json::Value::Array(arr)) => arr,
        _ => Vec::new(),
    };
    existing.insert(
        0,
        serde_json::json!({
            "surface": surface,
            "request": truncate(request, 600),
            "summary": final_output.map(|s| truncate(s, 600)),
            "at": chrono::Utc::now().timestamp(),
        }),
    );
    if existing.len() > MAX_RECENT_TASKS {
        existing.truncate(MAX_RECENT_TASKS);
    }
    set(
        project_id,
        "recent_tasks",
        &serde_json::Value::Array(existing),
    )?;
    Ok(())
}

pub fn recent_tasks(
    project_id: &str,
) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error + Send + Sync>> {
    Ok(match get(project_id, "recent_tasks")? {
        Some(serde_json::Value::Array(arr)) => arr,
        _ => Vec::new(),
    })
}

/// Truncate to at most `max` BYTES, cutting on a character boundary.
///
/// `&s[..max]` panics whenever byte `max` lands inside a multi-byte
/// character, and both callers pass model output and user requests.
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let end = s
        .char_indices()
        .map(|(index, _)| index)
        .take_while(|index| *index <= max)
        .last()
        .unwrap_or(0);
    format!("{}...", &s[..end])
}

#[cfg(test)]
mod truncate_tests {
    use super::truncate;

    #[test]
    fn short_text_is_unchanged() {
        assert_eq!(truncate("hello", 600), "hello");
    }

    /// `&s[..max]` panicked whenever byte `max` fell inside a character.
    /// Both callers pass model output, which is routinely non-ASCII.
    #[test]
    fn multibyte_text_truncates_without_panicking() {
        for filler in ["é", "日", "🙂"] {
            let text = filler.repeat(500);
            let truncated = truncate(&text, 600);
            assert!(truncated.ends_with("..."));
            assert!(truncated.len() <= 603);
            // Still valid UTF-8 with no replacement characters.
            assert!(!truncated.contains('\u{FFFD}'));
        }
    }

    #[test]
    fn ascii_truncates_at_the_cap() {
        let truncated = truncate(&"a".repeat(1000), 600);
        assert_eq!(truncated.len(), 603);
    }
}
