use crate::voice::{
    install_recommended_model, VoiceActivity, VoiceError, VoiceErrorCode, VoiceManager,
    VoiceModelInstallResponse, VoiceRecordStartResponse, VoiceRecordStopRequest, VoiceSpeakRequest,
    VoiceSpeakStopRequest, VoiceStateEvent, VoiceStatus, VoiceTranscript, STATE_EVENT,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRecordCancelRequest {
    session_id: String,
}

#[tauri::command]
pub async fn voice_status(
    manager: State<'_, Arc<VoiceManager>>,
) -> Result<VoiceStatus, VoiceError> {
    Ok(manager.status())
}

#[tauri::command]
pub async fn voice_model_install(
    app: AppHandle,
    manager: State<'_, Arc<VoiceManager>>,
) -> Result<VoiceModelInstallResponse, VoiceError> {
    if manager.status().activity != VoiceActivity::Idle {
        return Err(VoiceError::new(
            VoiceErrorCode::Busy,
            "Finish the active voice operation before updating its model.",
        ));
    }
    let response = install_recommended_model(
        &app,
        manager.model_store(),
        manager.install_state().as_ref(),
    )
    .await?;
    Ok(response)
}

#[tauri::command]
pub async fn voice_model_install_cancel(
    manager: State<'_, Arc<VoiceManager>>,
) -> Result<(), VoiceError> {
    manager.install_state().cancel();
    Ok(())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceLevel<'a> {
    session_id: &'a str,
    level: f32,
}

#[tauri::command]
pub async fn voice_record_start(
    app: AppHandle,
    manager: State<'_, Arc<VoiceManager>>,
) -> Result<VoiceRecordStartResponse, VoiceError> {
    let response = manager.start_recording()?;
    emit_state(
        &app,
        VoiceActivity::Recording,
        Some(&response.session_id),
        None,
        None,
    );

    let warm_manager = Arc::clone(manager.inner());
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = warm_manager.warm_model() {
            tracing::warn!("Could not warm local voice model: {error}");
        }
    });

    // Sample the peak off the audio thread. The session guard ends this task
    // on release, cancellation or the recording limit.
    let meter = Arc::clone(manager.inner());
    let meter_app = app.clone();
    let session_id = response.session_id.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(level) = meter.take_input_level(&session_id) {
            let reading = VoiceLevel {
                session_id: &session_id,
                level,
            };
            if meter_app.emit("voice:level", reading).is_err() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });

    let limit_manager = Arc::clone(manager.inner());
    let limit_app = app.clone();
    let limit_session = response.session_id.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(VoiceManager::recording_limit_delay()).await;
        match limit_manager.stop_recording_at_limit(&limit_session) {
            Ok(true) => emit_state(
                &limit_app,
                VoiceActivity::Recording,
                Some(&limit_session),
                None,
                Some("recording_limit_reached"),
            ),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!("Could not stop the microphone at its time limit: {error}");
                emit_state(
                    &limit_app,
                    VoiceActivity::Idle,
                    None,
                    None,
                    Some("recording_limit_failed"),
                );
            }
        }
    });
    Ok(response)
}

#[tauri::command]
pub async fn voice_record_stop(
    app: AppHandle,
    manager: State<'_, Arc<VoiceManager>>,
    request: VoiceRecordStopRequest,
) -> Result<VoiceTranscript, VoiceError> {
    let audio = manager.begin_transcription(&request.session_id)?;
    emit_state(
        &app,
        VoiceActivity::Transcribing,
        Some(&request.session_id),
        None,
        None,
    );
    let transcribe_manager = Arc::clone(manager.inner());
    let session_id = request.session_id.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        transcribe_manager.transcribe(&session_id, audio)
    })
    .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            manager.abandon_transcription(&request.session_id);
            Err(VoiceError::internal(format!(
                "Join voice transcription: {error}"
            )))
        }
    };
    emit_state(&app, VoiceActivity::Idle, None, None, None);
    schedule_idle_unload(Arc::clone(manager.inner()));
    result
}

fn schedule_idle_unload(idle_manager: Arc<VoiceManager>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5 * 60)).await;
        idle_manager.unload_model_if_idle();
    });
}

#[tauri::command]
pub async fn voice_record_cancel(
    app: AppHandle,
    manager: State<'_, Arc<VoiceManager>>,
    request: VoiceRecordCancelRequest,
) -> Result<(), VoiceError> {
    manager.cancel_recording(&request.session_id)?;
    schedule_idle_unload(Arc::clone(manager.inner()));
    emit_state(&app, VoiceActivity::Idle, None, None, Some("cancelled"));
    Ok(())
}

#[tauri::command]
pub async fn voice_speak(
    app: AppHandle,
    manager: State<'_, Arc<VoiceManager>>,
    request: VoiceSpeakRequest,
) -> Result<(), VoiceError> {
    manager.speak(&request.request_id, &request.text)?;
    emit_state(
        &app,
        VoiceActivity::Speaking,
        None,
        Some(&request.request_id),
        None,
    );

    let poll_manager = Arc::clone(manager.inner());
    let poll_app = app.clone();
    let request_id = request.request_id;
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            if poll_manager.speech_finished(&request_id) {
                emit_state(
                    &poll_app,
                    VoiceActivity::Idle,
                    None,
                    Some(&request_id),
                    Some("completed"),
                );
                break;
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn voice_speak_stop(
    app: AppHandle,
    manager: State<'_, Arc<VoiceManager>>,
    request: VoiceSpeakStopRequest,
) -> Result<(), VoiceError> {
    manager.stop_speaking(request.request_id.as_deref())?;
    emit_state(
        &app,
        VoiceActivity::Idle,
        None,
        request.request_id.as_deref(),
        Some("stopped"),
    );
    Ok(())
}

fn emit_state(
    app: &AppHandle,
    activity: VoiceActivity,
    session_id: Option<&str>,
    request_id: Option<&str>,
    reason: Option<&str>,
) {
    let payload = VoiceStateEvent {
        activity,
        session_id: session_id.map(str::to_string),
        request_id: request_id.map(str::to_string),
        reason: reason.map(str::to_string),
    };
    if let Err(error) = app.emit(STATE_EVENT, payload) {
        tracing::warn!("Could not emit voice state: {error}");
    }
}
