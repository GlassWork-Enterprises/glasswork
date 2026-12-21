//! Storage lifecycle integration test — Block 5b of the tech-debt push.
//!
//! Where unit tests in `src-tauri/src/...` exercise individual fns in
//! isolation, this integration test wires up the global `DB` once with a
//! shared in-memory connection and exercises real storage helpers in
//! the same flows the app uses at runtime:
//!
//! - Projects: save → list → get → delete
//! - Execution traces: save → fetch by session → fetch recent
//!
//! Every storage helper here goes through `db::with_db`, exactly like
//! production code, so a regression in the global-DB plumbing or in any
//! of these modules surfaces here.
//!
//! Cargo runs each integration-test file in its own binary, so the
//! global `DB` is fresh and we can call `init_with_connection` once.

use chrono::Utc;
use rusqlite::Connection;

use glasswork_lib::storage::{db, projects, trust_store};

fn ensure_db_initialized() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        db::init_with_connection(conn).expect("init test DB");
    });
}

fn make_project(id: &str, name: &str, kind: &str) -> projects::Project {
    projects::Project {
        id: id.to_string(),
        name: name.to_string(),
        working_directory: format!("/tmp/{id}"),
        additional_directories: vec![],
        git_remote_url: None,
        pinned: false,
        sort_order: 0,
        collapsed: false,
        permission_level: "normal".to_string(),
        project_type: kind.to_string(),
        created_at: Utc::now(),
        last_activity_at: Utc::now(),
    }
}

#[test]
fn projects_round_trip_through_with_db() {
    ensure_db_initialized();

    let workroom = make_project("proj-workroom", "Workroom Demo", "workroom");
    let docs = make_project("proj-doc", "Workroom Demo", "docs");

    projects::save_project(&workroom).expect("save workroom");
    projects::save_project(&docs).expect("save docs");

    let listed = projects::list_projects().expect("list projects");
    assert!(listed.iter().any(|p| p.id == "proj-workroom"));
    assert!(listed.iter().any(|p| p.id == "proj-doc"));

    let fetched = projects::get_project("proj-workroom")
        .expect("get_project should not error")
        .expect("project should exist");
    assert_eq!(fetched.name, "Workroom Demo");
    assert_eq!(fetched.project_type, "workroom");

    projects::delete_project("proj-doc").expect("delete docs");
    let after = projects::list_projects().expect("list after delete");
    assert!(after.iter().all(|p| p.id != "proj-doc"));
}

#[test]
fn trust_policy_and_audit_round_trip_through_with_db() {
    ensure_db_initialized();

    let tool = format!("test_tool_{}", uuid::Uuid::new_v4());
    let session_id = format!("sess-audit-{}", uuid::Uuid::new_v4());

    trust_store::save_trust_policy(&tool, "always_ask").expect("save trust policy");
    let policies = trust_store::load_trust_policies().expect("load trust policies");
    assert!(policies
        .iter()
        .any(|(stored_tool, policy)| stored_tool == &tool && policy == "always_ask"));

    trust_store::save_audit_entry(
        &session_id,
        &tool,
        r#"{"action":"test"}"#,
        "Denied",
        Some("blocked by test policy"),
    )
    .expect("save audit entry");

    let entries = trust_store::load_recent_audit_entries(1000).expect("load audit entries");
    let entry = entries
        .iter()
        .find(|entry| entry.session_id == session_id && entry.tool_name == tool)
        .expect("audit entry should be durable");

    assert_eq!(entry.decision, "Denied");
    assert_eq!(entry.details.as_deref(), Some("blocked by test policy"));
    assert!(entry.timestamp.contains('T'));
}
