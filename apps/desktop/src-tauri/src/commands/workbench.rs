use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::storage::workbench::WorkbenchSessionWrite;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchListSessionsRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchDeleteSessionRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchUpsertSessionRequest {
    pub session: Value,
    #[serde(default)]
    pub event_type: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub payload: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchAppendCommandRequest {
    pub session_id: String,
    pub body: String,
    #[serde(default)]
    pub anchor: Option<Value>,
}

#[tauri::command]
pub async fn workbench_list_sessions(
    request: WorkbenchListSessionsRequest,
) -> Result<Vec<Value>, String> {
    crate::storage::workbench::list_sessions(request.project_id, request.kind)
        .map_err(|error| format!("Could not list Workbench sessions: {error}"))
}

#[tauri::command]
pub async fn workbench_delete_session(
    request: WorkbenchDeleteSessionRequest,
) -> Result<Value, String> {
    crate::storage::workbench::delete_session(&request.session_id)
        .map_err(|error| format!("Could not delete Workbench session: {error}"))
}

#[tauri::command]
pub async fn workbench_upsert_session(
    request: WorkbenchUpsertSessionRequest,
) -> Result<Value, String> {
    let event_type = request
        .event_type
        .unwrap_or_else(|| "workbench.session_updated".to_string());
    let actor = request.actor.unwrap_or_else(|| "user".to_string());
    let session = request.session;
    let model_link = spreadsheet_model_link_from_session(&session);
    let saved = crate::storage::workbench::upsert_session(WorkbenchSessionWrite {
        session,
        event_type,
        actor,
        payload: request.payload.unwrap_or_else(|| json!({})),
    })
    .map_err(|error| format!("Could not save Workbench session: {error}"))?;
    if let Some((model_id, session_id, project_id)) = model_link {
        crate::storage::spreadsheet_model::link_model_to_session(
            &model_id,
            &session_id,
            project_id.as_deref(),
        )
        .map_err(|error| {
            format!("Could not link spreadsheet model to Workbench session: {error}")
        })?;
    }
    Ok(saved)
}

#[tauri::command]
pub async fn workbench_append_command(
    request: WorkbenchAppendCommandRequest,
) -> Result<Value, String> {
    let body = request.body.trim();
    if body.is_empty() {
        return Err("Command body is required.".to_string());
    }
    let mut session = crate::storage::workbench::get_session(&request.session_id)
        .map_err(|error| format!("Could not load Workbench session: {error}"))?
        .ok_or_else(|| format!("Workbench session not found: {}", request.session_id))?;
    append_command_projection(&mut session, body, request.anchor.clone())?;
    crate::storage::workbench::upsert_session(WorkbenchSessionWrite {
        session,
        event_type: "workbench.command_recorded".to_string(),
        actor: "agent".to_string(),
        payload: json!({
            "body": body,
            "anchor": request.anchor,
        }),
    })
    .map_err(|error| format!("Could not record Workbench command: {error}"))
}

fn append_command_projection(
    session: &mut Value,
    body: &str,
    anchor: Option<Value>,
) -> Result<(), String> {
    let object = session
        .as_object_mut()
        .ok_or_else(|| "Workbench session projection must be an object.".to_string())?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "Workbench session id is required.".to_string())?
        .to_string();
    let updated_at = Utc::now().to_rfc3339();
    let commands = object
        .entry("commands".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| "Workbench session commands must be an array.".to_string())?;
    commands.push(json!({
        "id": format!("{id}:cmd:{}", commands.len() + 1),
        "body": body,
        "createdAt": updated_at,
        "anchor": anchor,
    }));
    object.insert("updatedAt".to_string(), Value::String(updated_at));
    Ok(())
}

fn spreadsheet_model_link_from_session(
    session: &Value,
) -> Option<(String, String, Option<String>)> {
    let session_id = session.get("id")?.as_str()?.trim().to_string();
    if session.get("kind")?.as_str()? != "spreadsheet" {
        return None;
    }
    let model_id = session
        .get("importModel")?
        .get("spreadsheet")?
        .get("modelId")?
        .as_str()?
        .trim()
        .to_string();
    if session_id.is_empty() || model_id.is_empty() {
        return None;
    }
    let project_id = session
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    Some((model_id, session_id, project_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_do_not_create_fake_document_versions() {
        let mut session = json!({
            "id": "workbench-sheet",
            "updatedAt": "2026-01-01T00:00:00Z",
            "currentVersionId": "workbench-sheet:v1",
            "versions": [{
                "id": "workbench-sheet:v1",
                "label": "v1 Current",
                "createdAt": "2026-01-01T00:00:00Z",
                "author": "user",
                "summary": "Opened from project file."
            }],
            "commands": []
        });

        append_command_projection(&mut session, "Update B2", None).unwrap();

        assert_eq!(session["versions"].as_array().unwrap().len(), 1);
        assert_eq!(session["currentVersionId"], "workbench-sheet:v1");
        assert_eq!(session["commands"].as_array().unwrap().len(), 1);
    }
}
