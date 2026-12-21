//! Persistence for user-configured MCP connector servers.
//!
//! Only the non-secret configuration lives here. Bearer tokens are stored
//! in the OS keychain under `connector::<id>::bearer_token`
//! (`storage::keychain::set_connector_secret`), never in SQLite.

use super::db::with_db;
use serde::{Deserialize, Serialize};

/// How GlassWork reaches an MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    /// Streamable HTTP endpoint (`endpoint` is a URL).
    Http,
    /// Local child process speaking JSON-RPC over stdio (`endpoint` is a
    /// command line, shell-words parsed).
    Stdio,
}

impl McpTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            McpTransport::Http => "http",
            McpTransport::Stdio => "stdio",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        match value {
            "http" => Ok(McpTransport::Http),
            "stdio" => Ok(McpTransport::Stdio),
            other => Err(format!("Unknown MCP transport '{other}' (expected http|stdio)").into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerRecord {
    pub id: String,
    pub name: String,
    pub transport: McpTransport,
    pub endpoint: String,
    pub enabled: bool,
    pub created_at: i64,
}

pub fn list() -> Result<Vec<McpServerRecord>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, name, transport, endpoint, enabled, created_at
             FROM mcp_servers ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], record_from_row)?;
        Ok(rows.flatten().collect())
    })
}

pub fn get(id: &str) -> Result<Option<McpServerRecord>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, name, transport, endpoint, enabled, created_at
             FROM mcp_servers WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map([id], record_from_row)?;
        Ok(rows.next().transpose()?)
    })
}

pub fn upsert(
    id: Option<String>,
    name: &str,
    transport: McpTransport,
    endpoint: &str,
) -> Result<McpServerRecord, Box<dyn std::error::Error + Send + Sync>> {
    let name = name.trim();
    let endpoint = endpoint.trim();
    if name.is_empty() {
        return Err("Connector name is required".into());
    }
    if endpoint.is_empty() {
        return Err("Connector endpoint is required".into());
    }
    if transport == McpTransport::Http
        && !(endpoint.starts_with("http://") || endpoint.starts_with("https://"))
    {
        return Err("Remote connector endpoint must be an http(s) URL".into());
    }

    let record = McpServerRecord {
        id: id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        name: name.to_string(),
        transport,
        endpoint: endpoint.to_string(),
        enabled: true,
        created_at: chrono::Utc::now().timestamp(),
    };

    with_db(|conn| {
        conn.execute(
            "INSERT INTO mcp_servers (id, name, transport, endpoint, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                transport = excluded.transport,
                endpoint = excluded.endpoint",
            rusqlite::params![
                record.id,
                record.name,
                record.transport.as_str(),
                record.endpoint,
                record.enabled,
                record.created_at,
            ],
        )?;
        Ok(())
    })?;

    Ok(get(&record.id)?.unwrap_or(record))
}

pub fn delete(id: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        conn.execute("DELETE FROM mcp_servers WHERE id = ?1", [id])?;
        Ok(())
    })
}

/// Turn a connector on or off, returning the stored record. The flag is
/// the user's choice in Settings -> Connectors, and it is global: run
/// start and Settings refresh (`ConnectorManager::ensure_enabled_connected`)
/// connect only enabled servers, in every project, so a connector the
/// user turned off stays off across refreshes and restarts.
pub fn set_enabled(
    id: &str,
    enabled: bool,
) -> Result<McpServerRecord, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        conn.execute(
            "UPDATE mcp_servers SET enabled = ?2 WHERE id = ?1",
            rusqlite::params![id, enabled],
        )?;
        Ok(())
    })?;
    get(id)?.ok_or_else(|| format!("Unknown connector '{id}'").into())
}

fn record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpServerRecord> {
    let transport_raw: String = row.get(2)?;
    Ok(McpServerRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        transport: McpTransport::parse(&transport_raw).unwrap_or(McpTransport::Http),
        endpoint: row.get(3)?,
        enabled: row.get(4)?,
        created_at: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_round_trips() {
        assert_eq!(McpTransport::parse("http").unwrap(), McpTransport::Http);
        assert_eq!(McpTransport::parse("stdio").unwrap(), McpTransport::Stdio);
        assert!(McpTransport::parse("carrier-pigeon").is_err());
    }

    #[test]
    fn switching_an_unknown_connector_fails_instead_of_doing_nothing() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().expect("open in-memory db"),
        );
        let error = set_enabled("no-such-connector", false).unwrap_err();
        assert!(error.to_string().contains("Unknown connector"));
    }
}
