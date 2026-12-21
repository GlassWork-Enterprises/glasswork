use chrono::Utc;
use parking_lot::Mutex;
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
    pty_manager: State<'_, Arc<Mutex<PtyManager>>>,
) -> Result<(), String> {
    use storage::sessions::ThreadRemoval;
    if thread.is_some() {
        crate::commands::agent::stop_run(&agent_state, &session_id).await;
    }
    storage::sessions::remove_session(&session_id, thread)
        .map_err(|e| format!("Failed to delete session: {e}"))?;
    let _ = pty_manager.lock().close_session(&session_id);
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
