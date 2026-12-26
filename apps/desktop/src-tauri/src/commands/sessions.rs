use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::State;
use uuid::Uuid;

use crate::pty::PtyManager;
use crate::storage;
use crate::storage::sessions::{LlmProvider, Session, SessionStatus, SessionSurface, SessionType};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    pub name: String,
    pub session_type: SessionType,
    pub working_directory: Option<String>,
    pub provider: LlmProvider,
    pub surface: Option<SessionSurface>,
    pub project_id: Option<String>,
    /// Creating a task never pins its model. Only a fork sets this, to carry
    /// its source task's explicit pick (absent means unpinned).
    #[serde(default)]
    pub provider_pinned: bool,
    /// Forks inherit the source task's explicit choice to follow the app model.
    #[serde(default)]
    pub provider_follows_app: bool,
}

#[tauri::command]
pub async fn create_session(request: CreateSessionRequest) -> Result<Session, String> {
    let id = Uuid::new_v4().to_string();
    let now = Utc::now();

    // Resolve working directory
    let cwd = crate::pty::resolve_working_directory(request.working_directory.as_deref())?;

    let resolved_surface = resolve_surface(&request.session_type, request.surface);

    let session = Session {
        id: id.clone(),
        name: request.name,
        session_type: request.session_type.clone(),
        surface: resolved_surface,
        working_directory: Some(cwd.clone()),
        provider: request.provider,
        provider_pinned: request.provider_pinned,
        provider_follows_app: request.provider_follows_app,
        status: SessionStatus::Idle,
        starred: false,
        project_id: request.project_id,
        sort_order: 0,
        pinned: false,
        created_at: now,
        last_activity_at: now,
    };

    // Save to storage
    storage::sessions::save_session(&session)
        .await
        .map_err(|e| format!("Failed to save session: {}", e))?;

    tracing::info!("Created session: {} ({})", session.id, session.name);
    Ok(session)
}

#[tauri::command]
pub async fn list_sessions() -> Result<Vec<Session>, String> {
    storage::sessions::list_sessions()
        .await
        .map_err(|e| format!("Failed to list sessions: {}", e))
}

#[tauri::command]
pub async fn delete_session(
    session_id: String,
    thread: Option<storage::sessions::ThreadRemoval>,
    app: tauri::AppHandle,
    agent_state: State<'_, Arc<crate::commands::agent::AgentState>>,
    programs: State<'_, Arc<crate::managed_programs::ProgramManager>>,
    pty_manager: State<'_, PtyManager>,
) -> Result<(), String> {
    use storage::sessions::ThreadRemoval;
    if thread.is_some() {
        crate::commands::agent::stop_thread(&agent_state, &programs, &session_id).await;
    }
    storage::sessions::remove_session(&session_id, thread)
        .map_err(|e| format!("Failed to delete session: {e}"))?;
    pty_manager.close_session(&session_id);
    if let Some(removal) = thread {
        let event = match removal {
            ThreadRemoval::Archive => "thread.archived",
            ThreadRemoval::Purge => "thread.deleted",
        };
        super::conversation::emit_conversation_projection_changed(
            &app,
            &session_id,
            None,
            Some(event),
            None,
        );
    }
    tracing::info!("Deleted session: {}", session_id);
    Ok(())
}

#[tauri::command]
pub async fn update_session(session: Session) -> Result<Session, String> {
    storage::sessions::save_session(&session)
        .await
        .map_err(|e| format!("Failed to update session: {}", e))?;

    tracing::debug!("Updated session: {}", session.id);
    Ok(session)
}

fn resolve_surface(
    session_type: &SessionType,
    requested_surface: Option<SessionSurface>,
) -> SessionSurface {
    if let Some(surface) = requested_surface {
        return surface;
    }

    if *session_type == SessionType::Terminal {
        return SessionSurface::Workroom;
    }

    SessionSurface::Workroom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn follow_app_survives_fork_creation_and_ordinary_updates() {
        let _ = storage::db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
        let mut request = serde_json::json!({
            "name": "Research fork",
            "sessionType": "chat",
            "workingDirectory": ".",
            "provider": { "type": "ollama", "model": "test-model" },
            "surface": "workroom",
        });
        let legacy: CreateSessionRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(!legacy.provider_follows_app);

        request["providerFollowsApp"] = true.into();
        let fork = create_session(serde_json::from_value(request).unwrap())
            .await
            .unwrap();
        let mut restored = storage::sessions::get_session(&fork.id)
            .await
            .unwrap()
            .unwrap();
        assert!(restored.provider_follows_app);
        assert!(!restored.provider_pinned);
        restored.name = "Renamed fork".into();
        update_session(restored).await.unwrap();
        let mut renamed = list_sessions()
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.id == fork.id)
            .unwrap();
        assert!(renamed.provider_follows_app);
        assert_eq!(renamed.name, "Renamed fork");

        renamed.provider_pinned = true;
        assert!(update_session(renamed.clone()).await.is_err());
        renamed.provider_follows_app = false;
        update_session(renamed).await.unwrap();
        let fixed = storage::sessions::get_session(&fork.id)
            .await
            .unwrap()
            .unwrap();
        assert!(fixed.provider_pinned);
        assert!(!fixed.provider_follows_app);
    }
}
