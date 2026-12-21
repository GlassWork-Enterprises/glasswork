use rusqlite::Connection;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationRecord {
    pub id: i64,
    pub name: String,
}

pub fn applied_migrations(
    conn: &Connection,
) -> Result<Vec<MigrationRecord>, Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare("SELECT id, name FROM migrations ORDER BY id ASC")?;
    let rows = stmt.query_map([], |row| {
        Ok(MigrationRecord {
            id: row.get(0)?,
            name: row.get(1)?,
        })
    })?;

    let mut records = Vec::new();
    for row in rows {
        records.push(row?);
    }
    Ok(records)
}

pub fn assert_migration_history_is_sane(records: &[MigrationRecord]) -> Result<(), String> {
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut previous_id: Option<i64> = None;

    for record in records {
        if record.id <= 0 {
            return Err(format!("migration id must be positive: {}", record.id));
        }
        if record.name.trim().is_empty() {
            return Err(format!("migration {} has an empty name", record.id));
        }
        if !ids.insert(record.id) {
            return Err(format!("duplicate migration id {}", record.id));
        }
        if !names.insert(record.name.as_str()) {
            return Err(format!("duplicate migration name {}", record.name));
        }
        if let Some(previous) = previous_id {
            if record.id <= previous {
                return Err(format!(
                    "migration ids must be monotonic: {} came after {}",
                    record.id, previous
                ));
            }
        }
        previous_id = Some(record.id);
    }

    Ok(())
}
