//! Persistence for trust policies and the trust audit log.
//!
//! This was `storage::traces`, a name it kept after the agent-trace
//! persistence it was written for became dead code: nothing constructed an
//! `ExecutionTrace`, emitted `agent:trace`, or called `save_trace`, so the
//! trace half wrote and read an empty table while the trust half — which the
//! security layer depends on — sat under a name that described neither.

use super::db::with_db;
use crate::security::AuditEntry;
use chrono::{DateTime, Utc};
use rusqlite::Connection;

pub fn save_trust_policy(
    tool_name: &str,
    policy: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO trust_policies (tool_name, policy, updated_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![tool_name, policy, chrono::Utc::now().timestamp()],
        )?;
        Ok(())
    })
}

pub fn load_trust_policies(
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare("SELECT tool_name, policy FROM trust_policies")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;

        let mut policies = Vec::new();
        for policy in rows.flatten() {
            policies.push(policy);
        }
        Ok(policies)
    })
}

pub fn save_audit_entry(
    session_id: &str,
    tool_name: &str,
    action: &str,
    decision: &str,
    details: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| save_audit_entry_on(conn, session_id, tool_name, action, decision, details))
}

pub(crate) fn save_audit_entry_on(
    conn: &Connection,
    session_id: &str,
    tool_name: &str,
    action: &str,
    decision: &str,
    details: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    conn.execute(
        "INSERT INTO trust_audit (session_id, tool_name, action, decision, timestamp, details) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            session_id,
            tool_name,
            action,
            decision,
            chrono::Utc::now().timestamp(),
            details,
        ],
    )?;
    Ok(())
}

pub fn load_recent_audit_entries(
    limit: usize,
) -> Result<Vec<AuditEntry>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| load_recent_audit_entries_on(conn, limit))
}

pub(crate) fn load_recent_audit_entries_on(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<AuditEntry>, Box<dyn std::error::Error + Send + Sync>> {
    let limit = limit.clamp(1, 1000) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, session_id, tool_name, action, decision, timestamp, details
         FROM trust_audit
         ORDER BY timestamp DESC, id DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| {
        let timestamp: i64 = row.get(5)?;
        let timestamp = DateTime::from_timestamp(timestamp, 0)
            .unwrap_or_else(Utc::now)
            .to_rfc3339();
        Ok(AuditEntry {
            id: row.get::<_, i64>(0)?.to_string(),
            session_id: row.get(1)?,
            tool_name: row.get(2)?,
            action: row.get(3)?,
            decision: row.get(4)?,
            timestamp,
            details: row.get(6)?,
        })
    })?;

    let mut entries = Vec::new();
    for entry in rows {
        entries.push(entry?);
    }
    Ok(entries)
}
