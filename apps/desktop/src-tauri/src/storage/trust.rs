use super::db::with_db;
use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind, ResourcePolicyRule};

pub fn list_resource_policies(
) -> Result<Vec<ResourcePolicyRule>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, kind, effect, pattern, created_at
             FROM resource_policies
             ORDER BY kind ASC, effect DESC, pattern ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let kind: String = row.get(1)?;
            let effect: String = row.get(2)?;
            Ok(ResourcePolicyRule {
                id: row.get(0)?,
                kind: ResourcePolicyKind::from_storage(&kind),
                effect: ResourcePolicyEffect::from_storage(&effect),
                pattern: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;

        let mut policies = Vec::new();
        for policy in rows.flatten() {
            policies.push(policy);
        }
        Ok(policies)
    })
}

pub fn upsert_resource_policy(
    rule: &ResourcePolicyRule,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO resource_policies
             (id, kind, effect, pattern, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                rule.id,
                rule.kind.as_storage(),
                rule.effect.as_storage(),
                rule.pattern,
                rule.created_at,
            ],
        )?;
        Ok(())
    })
}

pub fn delete_resource_policy(
    id_or_pattern: &str,
    kind: Option<ResourcePolicyKind>,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let affected = if let Some(kind) = kind {
            conn.execute(
                "DELETE FROM resource_policies
                 WHERE kind = ?1 AND (id = ?2 OR pattern = ?2)",
                rusqlite::params![kind.as_storage(), id_or_pattern],
            )?
        } else {
            conn.execute(
                "DELETE FROM resource_policies WHERE id = ?1 OR pattern = ?1",
                rusqlite::params![id_or_pattern],
            )?
        };
        Ok(affected)
    })
}
