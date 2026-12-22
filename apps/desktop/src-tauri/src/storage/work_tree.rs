use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkTreeAnnotation {
    pub id: String,
    pub node_id: String,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub surface: String,
    pub kind: String,
    pub body: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkTreeNode {
    pub id: String,
    pub root_id: String,
    pub parent_id: Option<String>,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub surface: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub body: String,
    pub label: Option<String>,
    pub status: String,
    pub sequence: i64,
    pub external_id: Option<String>,
    pub metadata: serde_json::Value,
    pub created_at: i64,
    pub updated_at: i64,
    pub annotations: Vec<WorkTreeAnnotation>,
    pub children: Vec<WorkTreeNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkTreeView {
    pub surface: String,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub active_node_id: Option<String>,
    pub nodes: Vec<WorkTreeNode>,
}

#[derive(Debug, Clone)]
pub struct WorkTreeNodeInput {
    pub surface: String,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub parent_id: Option<String>,
    pub kind: String,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub body: Option<String>,
    pub label: Option<String>,
    pub status: Option<String>,
    pub external_id: Option<String>,
    pub metadata: serde_json::Value,
    pub make_active: bool,
}

#[derive(Debug, Clone)]
pub struct WorkTreeScope {
    pub surface: String,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkTreeAnnotationInput {
    pub node_id: String,
    pub kind: String,
    pub body: String,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkTreeBranchSummary {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub label: Option<String>,
    pub status: String,
}

pub fn record_node(
    input: WorkTreeNodeInput,
) -> Result<WorkTreeNode, Box<dyn std::error::Error + Send + Sync>> {
    insert_node(input, ParentSelection::ActiveOrExplicit)
}

/// Add delayed evidence under its run's saved parent. Advance an active
/// descendant only when every intervening node belongs to this same session.
pub(crate) fn record_node_on_session_branch(
    input: WorkTreeNodeInput,
) -> Result<WorkTreeNode, Box<dyn std::error::Error + Send + Sync>> {
    insert_node(input, ParentSelection::SessionBranch)
}

/// Attach a direct child to an established evidence node, even when the
/// same session has moved on. Make it active only if its parent still is.
pub(crate) fn record_child_if_parent_active(
    input: WorkTreeNodeInput,
) -> Result<WorkTreeNode, Box<dyn std::error::Error + Send + Sync>> {
    insert_node(input, ParentSelection::ExactBranchParent)
}

enum ParentSelection {
    ActiveOrExplicit,
    SessionBranch,
    ExactBranchParent,
}

fn insert_node(
    input: WorkTreeNodeInput,
    selection: ParentSelection,
) -> Result<WorkTreeNode, Box<dyn std::error::Error + Send + Sync>> {
    let now = Utc::now().timestamp();
    let surface = normalize_surface(input.surface);
    let scope = WorkTreeScope {
        surface: surface.clone(),
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
    };
    let scope_key = scope_key(&scope);
    let id = format!("wtn_{}", uuid::Uuid::new_v4());
    let metadata_json = serde_json::to_string(&input.metadata)?;

    crate::storage::db::with_db(|conn| {
        let tx = conn.unchecked_transaction()?;
        let conn = &*tx;
        let explicit = input
            .parent_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let active = match selection {
            ParentSelection::ActiveOrExplicit if explicit.is_some() => None,
            _ => active_node_id_with_conn(conn, &scope_key)?,
        };
        let (parent_id, make_active) = match selection {
            ParentSelection::ActiveOrExplicit => {
                (explicit.or(active.as_deref()), input.make_active)
            }
            ParentSelection::SessionBranch | ParentSelection::ExactBranchParent => {
                // A caller may supply a snapshot from the frontend. Resolve its
                // parent only inside this surface/project, including when inactive.
                if let Some(parent) = explicit {
                    let belongs: bool = conn.query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM work_tree_nodes WHERE id = ?1 AND scope_key = ?2
                         )",
                        params![parent, scope_key],
                        |row| row.get(0),
                    )?;
                    if !belongs {
                        return Err(
                            "Saved work-tree parent is outside this scope or no longer exists"
                                .into(),
                        );
                    }
                }
                let same_branch = active.as_deref() == explicit
                    || match (selection, active.as_deref(), input.session_id.as_deref()) {
                        (ParentSelection::SessionBranch, Some(leaf), Some(session)) => {
                            session_branch_contains(conn, &scope_key, leaf, explicit, session)?
                        }
                        _ => false,
                    };
                if same_branch {
                    (active.as_deref(), input.make_active)
                } else {
                    (explicit, false)
                }
            }
        };
        let root_id = match parent_id {
            Some(parent) => node_root_with_conn(conn, parent)?.unwrap_or_else(|| id.clone()),
            None => id.clone(),
        };
        let sequence = next_sequence_with_conn(conn, &root_id)?;
        conn.execute(
            "INSERT INTO work_tree_nodes (
                id, root_id, parent_id, scope_key, project_id, session_id, surface,
                kind, title, summary, body, label, status, sequence, external_id,
                metadata_json, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                id,
                root_id,
                parent_id,
                scope_key,
                input.project_id,
                input.session_id,
                surface,
                empty_to_default(input.kind, "step"),
                input.title
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| "Work step".to_string()),
                truncate(&input.summary.unwrap_or_default(), 1200),
                input.body.unwrap_or_default(),
                input.label.filter(|value| !value.trim().is_empty()),
                input.status.unwrap_or_else(|| "ok".to_string()),
                sequence,
                input.external_id.filter(|value| !value.trim().is_empty()),
                metadata_json,
                now,
                now,
            ],
        )?;
        if make_active {
            set_active_with_conn(conn, &scope_key, &scope, &id, now)?;
        }
        let node = load_node_with_conn(conn, &id, &mut HashSet::new())?;
        tx.commit()?;
        Ok(node)
    })
}

fn session_branch_contains(
    conn: &rusqlite::Connection,
    scope: &str,
    active_leaf: &str,
    saved_parent: Option<&str>,
    session: &str,
) -> rusqlite::Result<bool> {
    // Walk back through this session's own additions. A foreign node ends the
    // walk unless that node itself is the leaf the run captured at startup.
    conn.query_row(
        "WITH RECURSIVE path(id, parent_id, session_id) AS (
            SELECT id, parent_id, session_id FROM work_tree_nodes WHERE id = ?1 AND scope_key = ?2
            UNION
            SELECT n.id, n.parent_id, n.session_id FROM work_tree_nodes n JOIN path p ON n.id = p.parent_id
            WHERE n.scope_key = ?2 AND p.session_id = ?3 AND p.id IS NOT ?4
         )
         SELECT EXISTS(
            SELECT 1 FROM path WHERE id = ?4 OR (?4 IS NULL AND parent_id IS NULL AND session_id = ?3)
         )",
        params![active_leaf, scope, session, saved_parent],
        |row| row.get(0),
    )
}

pub fn load_tree(
    scope: WorkTreeScope,
) -> Result<WorkTreeView, Box<dyn std::error::Error + Send + Sync>> {
    let surface = normalize_surface(scope.surface.clone());
    let scope_key = scope_key(&scope);
    crate::storage::db::with_db(|conn| {
        let active_node_id = active_node_id_with_conn(conn, &scope_key)?;
        let mut stmt = conn.prepare(
            "SELECT id FROM work_tree_nodes
             WHERE scope_key = ?1 AND parent_id IS NULL
             ORDER BY created_at ASC, sequence ASC",
        )?;
        let rows = stmt.query_map([scope_key], |row| row.get::<_, String>(0))?;
        let mut seen = HashSet::new();
        let mut nodes = Vec::new();
        for row in rows {
            nodes.push(load_node_with_conn(conn, &row?, &mut seen)?);
        }
        Ok(WorkTreeView {
            surface,
            project_id: scope.project_id,
            session_id: scope.session_id,
            active_node_id,
            nodes,
        })
    })
}

pub fn set_active_leaf(
    scope: WorkTreeScope,
    node_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let scope_key = scope_key(&scope);
    let now = Utc::now().timestamp();
    crate::storage::db::with_db(|conn| {
        let node_scope: String = conn.query_row(
            "SELECT scope_key FROM work_tree_nodes WHERE id = ?1",
            [node_id],
            |row| row.get(0),
        )?;
        if node_scope != scope_key {
            return Err(format!("Node {node_id} does not belong to this work tree scope").into());
        }
        set_active_with_conn(conn, &scope_key, &scope, node_id, now)
    })
}

pub fn set_label(
    node_id: &str,
    label: Option<&str>,
) -> Result<WorkTreeNode, Box<dyn std::error::Error + Send + Sync>> {
    let now = Utc::now().timestamp();
    crate::storage::db::with_db(|conn| {
        conn.execute(
            "UPDATE work_tree_nodes SET label = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                label.map(str::trim).filter(|value| !value.is_empty()),
                now,
                node_id,
            ],
        )?;
        load_node_with_conn(conn, node_id, &mut HashSet::new())
    })
}

pub fn add_annotation(
    input: WorkTreeAnnotationInput,
) -> Result<WorkTreeAnnotation, Box<dyn std::error::Error + Send + Sync>> {
    let now = Utc::now().timestamp();
    let body = input.body.trim();
    if body.is_empty() {
        return Err("Annotation body cannot be empty".into());
    }
    crate::storage::db::with_db(|conn| {
        let (project_id, session_id, surface): (Option<String>, Option<String>, String) = conn
            .query_row(
                "SELECT project_id, session_id, surface FROM work_tree_nodes WHERE id = ?1",
                [&input.node_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        let annotation = WorkTreeAnnotation {
            id: format!("wta_{}", uuid::Uuid::new_v4()),
            node_id: input.node_id,
            project_id,
            session_id,
            surface,
            kind: empty_to_default(input.kind, "comment"),
            body: body.to_string(),
            status: input.status.unwrap_or_else(|| "open".to_string()),
            created_at: now,
            updated_at: now,
        };
        conn.execute(
            "INSERT INTO work_tree_annotations
                (id, node_id, project_id, session_id, surface, kind, body, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                annotation.id,
                annotation.node_id,
                annotation.project_id,
                annotation.session_id,
                annotation.surface,
                annotation.kind,
                annotation.body,
                annotation.status,
                annotation.created_at,
                annotation.updated_at,
            ],
        )?;
        Ok(annotation)
    })
}

/// Context budget for Run Tree instructions injected into prompts.
/// Open instructions ride on every run in scope, so they are capped: at
/// most `MAX_ACTIVE_INSTRUCTIONS` (most recent win) of at most
/// `MAX_INSTRUCTION_CHARS` each. When older instructions are dropped, one
/// honest placeholder line says so. Unbounded pinned text is how
/// long-lived projects rot their context window.
pub const MAX_ACTIVE_INSTRUCTIONS: usize = 5;
pub const MAX_INSTRUCTION_CHARS: usize = 500;

fn budget_instruction(body: String) -> String {
    if body.chars().count() <= MAX_INSTRUCTION_CHARS {
        return body;
    }
    let truncated: String = body.chars().take(MAX_INSTRUCTION_CHARS).collect();
    format!("{truncated}… [truncated — full text in the Run Tree rail]")
}

pub fn active_instructions(
    scope: WorkTreeScope,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let scope_key = scope_key(&scope);
    crate::storage::db::with_db(|conn| {
        let Some(mut node_id) = active_node_id_with_conn(conn, &scope_key)? else {
            return Ok(Vec::new());
        };
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(node_id.clone()) {
                break;
            }
            chain.push(node_id.clone());
            let parent: Option<String> = conn.query_row(
                "SELECT parent_id FROM work_tree_nodes WHERE id = ?1",
                [&node_id],
                |row| row.get(0),
            )?;
            let Some(parent) = parent else {
                break;
            };
            node_id = parent;
        }
        chain.reverse();
        let mut instructions = Vec::new();
        let mut stmt = conn.prepare(
            "SELECT body FROM work_tree_annotations
             WHERE node_id = ?1 AND kind = 'instruction' AND status = 'open'
             ORDER BY created_at ASC",
        )?;
        for id in chain {
            let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
            for row in rows {
                instructions.push(row?);
            }
        }
        let total = instructions.len();
        if total > MAX_ACTIVE_INSTRUCTIONS {
            // Most recent instructions win (list is ancestors-first,
            // oldest-first); surface the omission honestly.
            let dropped = total - MAX_ACTIVE_INSTRUCTIONS;
            instructions = instructions.split_off(dropped);
            instructions.push(format!(
                "({dropped} older Run Tree instruction{} omitted — resolve or re-pin in the Run Tree rail.)",
                if dropped == 1 { "" } else { "s" }
            ));
        }
        Ok(instructions.into_iter().map(budget_instruction).collect())
    })
}

pub fn active_branch_summaries(
    scope: WorkTreeScope,
    max_nodes: usize,
) -> Result<Vec<WorkTreeBranchSummary>, Box<dyn std::error::Error + Send + Sync>> {
    let scope_key = scope_key(&scope);
    crate::storage::db::with_db(|conn| {
        let Some(mut node_id) = active_node_id_with_conn(conn, &scope_key)? else {
            return Ok(Vec::new());
        };
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        while max_nodes == 0 || chain.len() < max_nodes {
            if !seen.insert(node_id.clone()) {
                break;
            }
            let (parent_id, kind, title, summary, label, status): (
                Option<String>,
                String,
                String,
                String,
                Option<String>,
                String,
            ) = conn.query_row(
                "SELECT parent_id, kind, title, summary, label, status
                 FROM work_tree_nodes WHERE id = ?1",
                [&node_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )?;
            chain.push(WorkTreeBranchSummary {
                id: node_id.clone(),
                kind,
                title,
                summary,
                label,
                status,
            });
            let Some(parent) = parent_id else {
                break;
            };
            node_id = parent;
        }
        chain.reverse();
        Ok(chain)
    })
}

pub fn scope_key(scope: &WorkTreeScope) -> String {
    let surface = normalize_surface(scope.surface.clone());
    if let Some(project_id) = scope
        .project_id
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        format!("{surface}:project:{project_id}")
    } else if let Some(session_id) = scope
        .session_id
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        format!("{surface}:session:{session_id}")
    } else {
        format!("{surface}:global")
    }
}

fn load_node_with_conn(
    conn: &rusqlite::Connection,
    node_id: &str,
    seen: &mut HashSet<String>,
) -> Result<WorkTreeNode, Box<dyn std::error::Error + Send + Sync>> {
    // Work Tree branches are intentionally long-lived. Loading them with
    // recursive rusqlite frames exhausted Tokio's relatively small worker
    // stack at roughly 200 nodes, aborting the whole desktop process. Walk
    // the database iteratively, then assemble the already-loaded nodes from
    // leaves to root. The explicit visited set still fails closed on cycles.
    let mut pending = vec![node_id.to_string()];
    let mut traversal = Vec::new();
    let mut discovered = HashSet::new();
    let mut records: HashMap<String, (WorkTreeNode, Vec<String>)> = HashMap::new();

    while let Some(current_id) = pending.pop() {
        if seen.contains(&current_id) || !discovered.insert(current_id.clone()) {
            return Err(format!("Cycle detected in work tree at {current_id}").into());
        }
        seen.insert(current_id.clone());
        let (node, child_ids) = load_node_record_with_conn(conn, &current_id)?;
        for child_id in child_ids.iter().rev() {
            pending.push(child_id.clone());
        }
        traversal.push(current_id.clone());
        records.insert(current_id, (node, child_ids));
    }

    let mut assembled = HashMap::new();
    for current_id in traversal.iter().rev() {
        let (mut node, child_ids) = records
            .remove(current_id)
            .ok_or_else(|| format!("Work tree node disappeared while loading: {current_id}"))?;
        node.children = child_ids
            .into_iter()
            .map(|child_id| {
                assembled
                    .remove(&child_id)
                    .ok_or_else(|| format!("Work tree child disappeared while loading: {child_id}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        assembled.insert(current_id.clone(), node);
    }

    for current_id in discovered {
        seen.remove(&current_id);
    }
    assembled
        .remove(node_id)
        .ok_or_else(|| format!("Work tree node not found after loading: {node_id}").into())
}

fn load_node_record_with_conn(
    conn: &rusqlite::Connection,
    node_id: &str,
) -> Result<(WorkTreeNode, Vec<String>), Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare(
        "SELECT id, root_id, parent_id, project_id, session_id, surface,
                kind, title, summary, body, label, status, sequence, external_id,
                metadata_json, created_at, updated_at
         FROM work_tree_nodes WHERE id = ?1",
    )?;
    let mut rows = stmt.query([node_id])?;
    let Some(row) = rows.next()? else {
        return Err(format!("Work tree node not found: {node_id}").into());
    };
    let metadata_json: String = row.get(14)?;
    let annotations = annotations_with_conn(conn, node_id)?;
    let child_ids = child_ids_with_conn(conn, node_id)?;
    let node = WorkTreeNode {
        id: row.get(0)?,
        root_id: row.get(1)?,
        parent_id: row.get(2)?,
        project_id: row.get(3)?,
        session_id: row.get(4)?,
        surface: row.get(5)?,
        kind: row.get(6)?,
        title: row.get(7)?,
        summary: row.get(8)?,
        body: row.get(9)?,
        label: row.get(10)?,
        status: row.get(11)?,
        sequence: row.get(12)?,
        external_id: row.get(13)?,
        metadata: serde_json::from_str(&metadata_json).unwrap_or(serde_json::Value::Null),
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        annotations,
        children: Vec::new(),
    };
    Ok((node, child_ids))
}

fn child_ids_with_conn(
    conn: &rusqlite::Connection,
    node_id: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM work_tree_nodes
         WHERE parent_id = ?1
         ORDER BY created_at ASC, sequence ASC",
    )?;
    let rows = stmt.query_map([node_id], |row| row.get(0))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
}

fn annotations_with_conn(
    conn: &rusqlite::Connection,
    node_id: &str,
) -> Result<Vec<WorkTreeAnnotation>, Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare(
        "SELECT id, node_id, project_id, session_id, surface, kind, body, status, created_at, updated_at
         FROM work_tree_annotations
         WHERE node_id = ?1 AND status != 'archived'
         ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map([node_id], |row| {
        Ok(WorkTreeAnnotation {
            id: row.get(0)?,
            node_id: row.get(1)?,
            project_id: row.get(2)?,
            session_id: row.get(3)?,
            surface: row.get(4)?,
            kind: row.get(5)?,
            body: row.get(6)?,
            status: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
}

fn node_root_with_conn(
    conn: &rusqlite::Connection,
    node_id: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    match conn.query_row(
        "SELECT root_id FROM work_tree_nodes WHERE id = ?1",
        [node_id],
        |row| row.get(0),
    ) {
        Ok(root_id) => Ok(Some(root_id)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(Box::new(error)),
    }
}

fn next_sequence_with_conn(
    conn: &rusqlite::Connection,
    root_id: &str,
) -> Result<i64, Box<dyn std::error::Error + Send + Sync>> {
    conn.query_row(
        "SELECT COALESCE(MAX(sequence), -1) + 1 FROM work_tree_nodes WHERE root_id = ?1",
        [root_id],
        |row| row.get(0),
    )
    .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
}

fn active_node_id_with_conn(
    conn: &rusqlite::Connection,
    scope_key: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    match conn.query_row(
        "SELECT active_node_id FROM work_tree_active_leaf WHERE scope_key = ?1",
        [scope_key],
        |row| row.get(0),
    ) {
        Ok(node_id) => Ok(Some(node_id)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(Box::new(error)),
    }
}

fn set_active_with_conn(
    conn: &rusqlite::Connection,
    scope_key: &str,
    scope: &WorkTreeScope,
    node_id: &str,
    now: i64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let surface = normalize_surface(scope.surface.clone());
    conn.execute(
        "INSERT INTO work_tree_active_leaf
            (scope_key, surface, project_id, session_id, active_node_id, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(scope_key) DO UPDATE SET
            active_node_id = excluded.active_node_id,
            updated_at = excluded.updated_at",
        params![
            scope_key,
            surface,
            scope.project_id,
            scope.session_id,
            node_id,
            now,
        ],
    )?;
    Ok(())
}

fn empty_to_default(value: String, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_surface(value: String) -> String {
    match value.trim() {
        // Compatibility-only for work-tree rows written before these modes were
        // folded into Workroom.
        "" | "grounded_research" | "knowledge" | "knowledge_lm" | "local_coding" | "cody" => {
            "workroom".to_string()
        }
        other => other.to_string(),
    }
}

fn truncate(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let truncated = chars.by_ref().take(max).collect::<String>();
    if chars.next().is_none() {
        value.to_string()
    } else {
        format!("{truncated}...")
    }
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
    fn records_nodes_as_active_leaf_branches() {
        init_test_db();
        let scope = WorkTreeScope {
            surface: "workroom".to_string(),
            project_id: Some(format!("project-{}", uuid::Uuid::new_v4())),
            session_id: None,
        };
        let first = record_node(WorkTreeNodeInput {
            surface: scope.surface.clone(),
            project_id: scope.project_id.clone(),
            session_id: None,
            parent_id: None,
            kind: "user_prompt".to_string(),
            title: Some("Prompt".to_string()),
            summary: Some("Do the thing".to_string()),
            body: None,
            label: None,
            status: None,
            external_id: None,
            metadata: serde_json::json!({}),
            make_active: true,
        })
        .expect("record first");
        let second = record_node(WorkTreeNodeInput {
            surface: scope.surface.clone(),
            project_id: scope.project_id.clone(),
            session_id: None,
            parent_id: None,
            kind: "answer".to_string(),
            title: Some("Answer".to_string()),
            summary: None,
            body: Some("Done".to_string()),
            label: None,
            status: None,
            external_id: None,
            metadata: serde_json::json!({}),
            make_active: true,
        })
        .expect("record second");

        assert_eq!(second.parent_id.as_deref(), Some(first.id.as_str()));
        let tree = load_tree(scope).expect("load tree");
        assert_eq!(tree.active_node_id.as_deref(), Some(second.id.as_str()));
        assert_eq!(tree.nodes.len(), 1);
        assert_eq!(tree.nodes[0].children.len(), 1);
    }

    #[test]
    fn delayed_writes_to_an_initially_empty_tree_respect_scope_and_session() {
        init_test_db();
        let scope = WorkTreeScope {
            surface: "workroom".into(),
            project_id: Some(uuid::Uuid::new_v4().to_string()),
            session_id: None,
        };
        let input = WorkTreeNodeInput {
            surface: scope.surface.clone(),
            project_id: scope.project_id.clone(),
            session_id: Some("first-session".into()),
            parent_id: None,
            kind: "step".into(),
            title: None,
            summary: None,
            body: None,
            label: None,
            status: None,
            external_id: None,
            metadata: serde_json::Value::Null,
            make_active: true,
        };
        let root = record_node(input.clone()).unwrap();
        let first = record_node_on_session_branch(input.clone()).unwrap();
        assert_eq!(first.parent_id.as_ref(), Some(&root.id));
        let direct = record_child_if_parent_active(WorkTreeNodeInput {
            parent_id: Some(root.id.clone()),
            ..input.clone()
        })
        .unwrap();
        assert_eq!(direct.parent_id.as_ref(), Some(&root.id));
        assert_eq!(
            load_tree(scope.clone()).unwrap().active_node_id.as_ref(),
            Some(&first.id)
        );

        let sibling = record_node_on_session_branch(WorkTreeNodeInput {
            session_id: Some("other-session".into()),
            ..input.clone()
        })
        .unwrap();
        assert!(sibling.parent_id.is_none());
        assert_eq!(
            load_tree(scope.clone()).unwrap().active_node_id,
            Some(first.id)
        );

        let other = record_node(WorkTreeNodeInput {
            project_id: Some(uuid::Uuid::new_v4().to_string()),
            ..input.clone()
        })
        .unwrap();
        let invalid = record_node_on_session_branch(WorkTreeNodeInput {
            parent_id: Some(other.id),
            ..input
        });
        assert!(invalid.is_err());
        assert_eq!(load_tree(scope).unwrap().nodes.len(), 2);
    }

    #[test]
    fn annotations_attach_to_nodes() {
        init_test_db();
        let node = record_node(WorkTreeNodeInput {
            surface: "workroom".to_string(),
            project_id: Some(format!("project-{}", uuid::Uuid::new_v4())),
            session_id: None,
            parent_id: None,
            kind: "citation".to_string(),
            title: Some("Citation".to_string()),
            summary: None,
            body: Some("A cited passage".to_string()),
            label: None,
            status: None,
            external_id: None,
            metadata: serde_json::json!({}),
            make_active: true,
        })
        .expect("record node");
        let annotation = add_annotation(WorkTreeAnnotationInput {
            node_id: node.id.clone(),
            kind: "instruction".to_string(),
            body: "Use only sec.gov for this figure.".to_string(),
            status: None,
        })
        .expect("add annotation");
        assert_eq!(annotation.kind, "instruction");

        let loaded = load_tree(WorkTreeScope {
            surface: "workroom".to_string(),
            project_id: node.project_id.clone(),
            session_id: None,
        })
        .expect("load tree");
        assert_eq!(loaded.nodes[0].annotations.len(), 1);
    }

    #[test]
    fn active_instructions_are_budgeted() {
        init_test_db();
        let project_id = Some(format!("project-{}", uuid::Uuid::new_v4()));
        let node = record_node(WorkTreeNodeInput {
            surface: "workroom".to_string(),
            project_id: project_id.clone(),
            session_id: None,
            parent_id: None,
            kind: "task".to_string(),
            title: Some("Task".to_string()),
            summary: None,
            body: None,
            label: None,
            status: None,
            external_id: None,
            metadata: serde_json::json!({}),
            make_active: true,
        })
        .expect("record node");

        for index in 0..7 {
            add_annotation(WorkTreeAnnotationInput {
                node_id: node.id.clone(),
                kind: "instruction".to_string(),
                body: format!("instruction {index} {}", "x".repeat(600)),
                status: None,
            })
            .expect("add annotation");
        }

        let instructions = active_instructions(WorkTreeScope {
            surface: "workroom".to_string(),
            project_id,
            session_id: None,
        })
        .expect("active instructions");

        // 5 most recent + 1 omission notice.
        assert_eq!(instructions.len(), MAX_ACTIVE_INSTRUCTIONS + 1);
        assert!(instructions[0].starts_with("instruction 2"));
        assert!(instructions
            .last()
            .expect("notice")
            .contains("2 older Run Tree instructions omitted"));
        // Every injected instruction respects the per-item char budget
        // (plus the short truncation marker).
        for instruction in &instructions {
            assert!(instruction.chars().count() <= MAX_INSTRUCTION_CHARS + 60);
            if instruction.starts_with("instruction") {
                assert!(instruction.contains("[truncated"));
            }
        }
    }

    #[test]
    fn loads_deep_work_tree_without_recursive_database_frames() {
        init_test_db();
        let scope = WorkTreeScope {
            surface: "workroom".to_string(),
            project_id: Some(format!("project-{}", uuid::Uuid::new_v4())),
            session_id: None,
        };
        for index in 0..512 {
            record_node(WorkTreeNodeInput {
                surface: scope.surface.clone(),
                project_id: scope.project_id.clone(),
                session_id: None,
                parent_id: None,
                kind: "step".to_string(),
                title: Some(format!("Step {index}")),
                summary: None,
                body: None,
                label: None,
                status: None,
                external_id: None,
                metadata: serde_json::json!({}),
                make_active: true,
            })
            .expect("record deep node");
        }

        let tree = load_tree(scope).expect("load deep tree");
        let mut depth = 0;
        let mut current = tree.nodes.first();
        while let Some(node) = current {
            depth += 1;
            current = node.children.first();
        }
        assert_eq!(depth, 512);
    }
}
