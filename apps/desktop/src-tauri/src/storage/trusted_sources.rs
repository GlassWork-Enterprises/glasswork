use super::db::with_db;
use super::trusted_seed::DEFAULT_TRUSTED_SOURCES;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedSource {
    pub id: String,
    pub domain: String,
    pub label: String,
    /// "default" (seeded) or "user".
    pub source: String,
    pub added_at: i64,
}

const SETTING_TRUSTED_ONLY: &str = "workroom.trusted_only";
const SETTING_SEED_VERSION: &str = "workroom.trusted_seed_version";
const CURRENT_SEED_VERSION: i32 = 1;

pub fn list() -> Result<Vec<TrustedSource>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, domain, label, source, added_at
             FROM trusted_sources
             ORDER BY source DESC, domain ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(TrustedSource {
                id: row.get(0)?,
                domain: row.get(1)?,
                label: row.get(2)?,
                source: row.get(3)?,
                added_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows.flatten() {
            out.push(r);
        }
        Ok(out)
    })
}

pub fn add(
    domain: &str,
    label: Option<&str>,
) -> Result<TrustedSource, Box<dyn std::error::Error + Send + Sync>> {
    let normalized = normalize_domain(domain)?;
    let id = uuid::Uuid::new_v4().to_string();
    let label_value = label.unwrap_or(&normalized).to_string();
    let added_at = chrono::Utc::now().timestamp();

    with_db(|conn| {
        conn.execute(
            "INSERT INTO trusted_sources (id, domain, label, source, added_at)
             VALUES (?1, ?2, ?3, 'user', ?4)
             ON CONFLICT(domain) DO UPDATE SET label = excluded.label",
            rusqlite::params![id, normalized, label_value, added_at],
        )?;
        Ok(())
    })?;

    Ok(TrustedSource {
        id,
        domain: normalized,
        label: label_value,
        source: "user".to_string(),
        added_at,
    })
}

// Default rows are removable too; the one-time seed version flag keeps
// deleted defaults from being re-seeded on the next launch.
pub fn remove(id: &str) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let n = conn.execute(
            "DELETE FROM trusted_sources WHERE id = ?1",
            rusqlite::params![id],
        )?;
        Ok(n)
    })
}

pub fn get_trusted_only() -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let value: Option<String> = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                [SETTING_TRUSTED_ONLY],
                |row| row.get(0),
            )
            .ok();
        Ok(value.as_deref().map(|v| v == "true").unwrap_or(false))
    })
}

pub fn set_trusted_only(value: bool) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value_json) VALUES (?1, ?2)",
            rusqlite::params![SETTING_TRUSTED_ONLY, if value { "true" } else { "false" }],
        )?;
        Ok(())
    })
}

pub fn seed_defaults_if_needed() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let stored: Option<String> = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                [SETTING_SEED_VERSION],
                |row| row.get(0),
            )
            .ok();
        let current_version: i32 = stored.as_deref().and_then(|v| v.parse().ok()).unwrap_or(0);

        if current_version >= CURRENT_SEED_VERSION {
            return Ok(());
        }

        let now = chrono::Utc::now().timestamp();
        for seed in DEFAULT_TRUSTED_SOURCES {
            let id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT OR IGNORE INTO trusted_sources (id, domain, label, source, added_at)
                 VALUES (?1, ?2, ?3, 'default', ?4)",
                rusqlite::params![id, seed.domain, seed.label, now],
            )?;
        }

        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value_json) VALUES (?1, ?2)",
            rusqlite::params![SETTING_SEED_VERSION, CURRENT_SEED_VERSION.to_string()],
        )?;
        Ok(())
    })
}

fn normalize_domain(input: &str) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let trimmed = input.trim().trim_matches('/').to_lowercase();
    if trimmed.is_empty() {
        return Err("Domain must not be empty".into());
    }

    // Accept either a bare domain ("bls.gov") or a full URL — extract the host
    // when a scheme is present.
    let host = if trimmed.contains("://") {
        let parsed = url::Url::parse(&trimmed).map_err(|e| format!("Invalid URL: {e}"))?;
        parsed
            .host_str()
            .ok_or_else(|| "URL has no host".to_string())?
            .to_string()
    } else {
        trimmed
    };

    // Strip a leading "www." so subdomain matching covers it.
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();

    if !host.contains('.') || host.contains(' ') {
        return Err(format!("'{host}' does not look like a domain").into());
    }
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_scheme_and_www() {
        assert_eq!(
            normalize_domain("https://www.bls.gov/cps/").unwrap(),
            "bls.gov"
        );
        assert_eq!(normalize_domain("BLS.GOV").unwrap(), "bls.gov");
        assert_eq!(normalize_domain("data.bls.gov").unwrap(), "data.bls.gov");
    }

    #[test]
    fn normalize_rejects_empty_or_no_dot() {
        assert!(normalize_domain("").is_err());
        assert!(normalize_domain("localhost").is_err());
        assert!(normalize_domain("not a domain").is_err());
    }
}
