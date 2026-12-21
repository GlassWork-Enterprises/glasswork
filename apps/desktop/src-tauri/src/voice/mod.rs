mod audio;
mod catalog;
mod manager;
mod recognizer;
mod synthesizer;
mod types;

#[cfg(test)]
pub(crate) use audio::AudioRecorder;
pub use catalog::install_recommended_model;
pub use manager::VoiceManager;
#[cfg(test)]
pub(crate) use recognizer::{SpeechRecognizer, WhisperRecognizer};
#[cfg(test)]
pub(crate) use synthesizer::SpeechSynthesizer;
#[cfg(test)]
pub(crate) use types::RecordedAudio;
pub use types::{
    VoiceActivity, VoiceError, VoiceErrorCode, VoiceModelInstallResponse, VoiceRecordStartResponse,
    VoiceRecordStopRequest, VoiceSpeakRequest, VoiceSpeakStopRequest, VoiceStateEvent, VoiceStatus,
    VoiceTranscript,
};

pub const MODEL_PROGRESS_EVENT: &str = "voice:model-progress";
pub const STATE_EVENT: &str = "voice:state";
