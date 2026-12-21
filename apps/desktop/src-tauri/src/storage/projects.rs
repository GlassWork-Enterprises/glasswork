use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::db;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub working_directory: String,
    /// Extra folders the project can read alongside the working directory.
    /// Serialized as a JSON array column; defaults to empty for old rows.
    #[serde(default)]
    pub additional_directories: Vec<String>,
    pub git_remote_url: Option<String>,
    pub pinned: bool,
    pub sort_order: i32,
    pub collapsed: bool,
    pub permission_level: String,
    pub project_type: String,
    pub created_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
}

pub fn save_project(project: &Project) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| save_project_conn(conn, project))
}

pub(crate) fn save_project_conn(
    conn: &rusqlite::Connection,
    project: &Project,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Upsert, never `INSERT OR REPLACE`: with `PRAGMA foreign_keys = ON`,
    // REPLACE deletes the existing row first, firing every child FK
    // action — gr_sources/gr_chunks CASCADE away and workroom_threads/
    // source_refs/sessions project links get SET NULL on a mere rename
    // or pin toggle.
    conn.execute(
        "INSERT INTO projects (
            id, name, working_directory, git_remote_url, pinned,
            sort_order, collapsed, permission_level, project_type, created_at, last_activity_at,
            additional_directories
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            working_directory = excluded.working_directory,
            git_remote_url = excluded.git_remote_url,
            pinned = excluded.pinned,
            sort_order = excluded.sort_order,
            collapsed = excluded.collapsed,
            permission_level = excluded.permission_level,
            project_type = excluded.project_type,
            created_at = excluded.created_at,
            last_activity_at = excluded.last_activity_at,
            additional_directories = excluded.additional_directories",
        rusqlite::params![
            project.id,
            project.name,
            project.working_directory,
            project.git_remote_url,
            project.pinned as i32,
            project.sort_order,
            project.collapsed as i32,
            project.permission_level,
            project.project_type,
            project.created_at.to_rfc3339(),
            project.last_activity_at.to_rfc3339(),
            serde_json::to_string(&project.additional_directories)
                .unwrap_or_else(|_| "[]".to_string()),
        ],
    )?;
    Ok(())
}

pub fn list_projects() -> Result<Vec<Project>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, name, working_directory, git_remote_url, pinned,
                    sort_order, collapsed, permission_level, project_type, created_at, last_activity_at,
                    additional_directories
             FROM projects ORDER BY pinned DESC, sort_order ASC, last_activity_at DESC"
        )?;

        let projects = stmt
            .query_map([], |row| {
                let pinned_int: i32 = row.get(4)?;
                let collapsed_int: i32 = row.get(6)?;
                let created_at_str: String = row.get(9)?;
                let last_activity_at_str: String = row.get(10)?;
                let additional_directories_json: String = row.get(11)?;

                Ok(Project {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    working_directory: row.get(2)?,
                    additional_directories: serde_json::from_str(&additional_directories_json)
                        .unwrap_or_default(),
                    git_remote_url: row.get(3)?,
                    pinned: pinned_int != 0,
                    sort_order: row.get(5)?,
                    collapsed: collapsed_int != 0,
                    permission_level: row.get(7)?,
                    project_type: row.get(8)?,
                    created_at: chrono::DateTime::parse_from_rfc3339(&created_at_str)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now()),
                    last_activity_at: chrono::DateTime::parse_from_rfc3339(&last_activity_at_str)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now()),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(projects)
    })
}

pub fn get_project(
    project_id: &str,
) -> Result<Option<Project>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, name, working_directory, git_remote_url, pinned,
                    sort_order, collapsed, permission_level, project_type, created_at, last_activity_at,
                    additional_directories
             FROM projects WHERE id = ?"
        )?;

        let project = stmt
            .query_row([project_id], |row| {
                let pinned_int: i32 = row.get(4)?;
                let collapsed_int: i32 = row.get(6)?;
                let created_at_str: String = row.get(9)?;
                let last_activity_at_str: String = row.get(10)?;
                let additional_directories_json: String = row.get(11)?;

                Ok(Project {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    working_directory: row.get(2)?,
                    additional_directories: serde_json::from_str(&additional_directories_json)
                        .unwrap_or_default(),
                    git_remote_url: row.get(3)?,
                    pinned: pinned_int != 0,
                    sort_order: row.get(5)?,
                    collapsed: collapsed_int != 0,
                    permission_level: row.get(7)?,
                    project_type: row.get(8)?,
                    created_at: chrono::DateTime::parse_from_rfc3339(&created_at_str)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now()),
                    last_activity_at: chrono::DateTime::parse_from_rfc3339(&last_activity_at_str)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now()),
                })
            })
            .optional()?;

        Ok(project)
    })
}

pub fn delete_project(project_id: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        conn.execute("DELETE FROM projects WHERE id = ?", [project_id])?;
        Ok(())
    })
}

pub fn update_sort_orders(
    orders: &[(String, i32)],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare("UPDATE projects SET sort_order = ? WHERE id = ?")?;
        for (id, order) in orders {
            stmt.execute(rusqlite::params![order, id])?;
        }
        Ok(())
    })
}
