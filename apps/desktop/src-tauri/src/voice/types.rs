use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceErrorCode {
    Busy,
    Cancelled,
    InvalidSession,
    MicrophoneDenied,
    MicrophoneUnavailable,
    ModelCorrupt,
    ModelMissing,
    ModelUnavailable,
    NoSpeech,
    SynthesisUnavailable,
    Internal,
}

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{message}")]
#[serde(rename_all = "camelCase")]
pub struct VoiceError {
    pub code: VoiceErrorCode,
    pub message: String,
}

impl VoiceError {
    pub fn new(code: VoiceErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::Internal, message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceModelState {
    Missing,
    Ready,
    UpdateAvailable,
    Downloading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceModelEngine {
    WhisperCpp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceModelCapability {
    SpeechRecognition,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceModelStatus {
    pub id: String,
    pub revision: String,
    pub engine: VoiceModelEngine,
    pub capability: VoiceModelCapability,
    pub display_name: String,
    pub language: String,
    pub download_bytes: u64,
    pub license_name: String,
    pub license_url: String,
    pub state: VoiceModelState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceActivity {
    Idle,
    Recording,
    Transcribing,
    Speaking,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub model: VoiceModelStatus,
    pub activity: VoiceActivity,
    pub active_session_id: Option<String>,
    pub active_speech_request_id: Option<String>,
    pub synthesis_available: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceModelProgressEvent {
    pub model_id: String,
    pub status: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress: f64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStateEvent {
    pub activity: VoiceActivity,
    pub session_id: Option<String>,
    pub request_id: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRecordStartResponse {
    pub session_id: String,
    pub max_duration_seconds: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRecordStopRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceTranscript {
    pub text: String,
    pub duration_ms: u64,
    pub model_id: String,
    pub model_revision: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSpeakRequest {
    pub request_id: String,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSpeakStopRequest {
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceModelInstallResponse {
    pub model_id: String,
    pub revision: String,
    pub installed: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct RecordedAudio {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
}
