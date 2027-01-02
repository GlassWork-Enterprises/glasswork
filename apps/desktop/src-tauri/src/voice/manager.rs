use super::audio::{AudioRecorder, CpalRecorder, MAX_RECORDING_SECONDS};
use super::catalog::{InstalledVoiceModel, VoiceInstallState, VoiceModelStore};
use super::recognizer::{SpeechRecognizer, WhisperRecognizer};
use super::synthesizer::{SpeechSynthesizer, SystemSpeechSynthesizer};
use super::types::{
    RecordedAudio, VoiceActivity, VoiceError, VoiceErrorCode, VoiceRecordStartResponse,
    VoiceStatus, VoiceTranscript,
};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

enum RecordingState {
    Idle,
    Recording {
        session_id: String,
        model: InstalledVoiceModel,
    },
    RecordingAtLimit {
        session_id: String,
        model: InstalledVoiceModel,
        audio: RecordedAudio,
    },
    Transcribing {
        session_id: String,
        model: InstalledVoiceModel,
        cancelled: bool,
    },
}

pub struct VoiceManager {
    state: Mutex<RecordingState>,
    recorder: Mutex<Box<dyn AudioRecorder>>,
    recognizer: Arc<dyn SpeechRecognizer>,
    synthesizer: Mutex<Box<dyn SpeechSynthesizer>>,
    active_speech_request: Mutex<Option<String>>,
    model_store: VoiceModelStore,
    install_state: Arc<VoiceInstallState>,
}

impl VoiceManager {
    pub fn new(app_data_dir: PathBuf) -> Self {
        Self {
            state: Mutex::new(RecordingState::Idle),
            recorder: Mutex::new(Box::new(CpalRecorder::new())),
            recognizer: Arc::new(WhisperRecognizer::new()),
            synthesizer: Mutex::new(Box::new(SystemSpeechSynthesizer::new())),
            active_speech_request: Mutex::new(None),
            model_store: VoiceModelStore::new(app_data_dir),
            install_state: Arc::new(VoiceInstallState::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(
        app_data_dir: PathBuf,
        recorder: Box<dyn AudioRecorder>,
        recognizer: Arc<dyn SpeechRecognizer>,
        synthesizer: Box<dyn SpeechSynthesizer>,
    ) -> Self {
        Self {
            state: Mutex::new(RecordingState::Idle),
            recorder: Mutex::new(recorder),
            recognizer,
            synthesizer: Mutex::new(synthesizer),
            active_speech_request: Mutex::new(None),
            model_store: VoiceModelStore::new(app_data_dir),
            install_state: Arc::new(VoiceInstallState::default()),
        }
    }

    pub(crate) fn model_store(&self) -> &VoiceModelStore {
        &self.model_store
    }

    pub fn install_state(&self) -> Arc<VoiceInstallState> {
        Arc::clone(&self.install_state)
    }

    pub fn status(&self) -> VoiceStatus {
        let (activity, active_session_id) = match &*self.state.lock() {
            RecordingState::Idle => (VoiceActivity::Idle, None),
            RecordingState::Recording { session_id, .. } => {
                (VoiceActivity::Recording, Some(session_id.clone()))
            }
            RecordingState::RecordingAtLimit { session_id, .. } => {
                (VoiceActivity::Recording, Some(session_id.clone()))
            }
            RecordingState::Transcribing { session_id, .. } => {
                (VoiceActivity::Transcribing, Some(session_id.clone()))
            }
        };
        let speech_request = self.active_speech_request.lock().clone();
        let activity = if activity == VoiceActivity::Idle && speech_request.is_some() {
            VoiceActivity::Speaking
        } else {
            activity
        };
        VoiceStatus {
            model: self.model_store.status(self.install_state.is_running()),
            activity,
            active_session_id,
            active_speech_request_id: speech_request,
            synthesis_available: self.synthesizer.lock().available(),
        }
    }

    pub fn start_recording(&self) -> Result<VoiceRecordStartResponse, VoiceError> {
        if self.install_state.is_running() {
            return Err(VoiceError::new(
                VoiceErrorCode::Busy,
                "Wait for the voice model download to finish.",
            ));
        }
        let model = self.model_store.active_model().ok_or_else(|| {
            VoiceError::new(
                VoiceErrorCode::ModelMissing,
                "Download the local voice model before recording.",
            )
        })?;
        let mut state = self.state.lock();
        if !matches!(*state, RecordingState::Idle) {
            return Err(VoiceError::new(
                VoiceErrorCode::Busy,
                "GlassWork is already recording or transcribing speech.",
            ));
        }
        self.stop_speaking(None)?;
        self.recorder.lock().start()?;
        let session_id = Uuid::new_v4().to_string();
        *state = RecordingState::Recording {
            session_id: session_id.clone(),
            model,
        };
        Ok(VoiceRecordStartResponse {
            session_id,
            max_duration_seconds: MAX_RECORDING_SECONDS,
        })
    }

    /// Only level information leaves the recorder while a take is live.
    pub fn take_input_level(&self, session_id: &str) -> Option<f32> {
        let state = self.state.lock();
        match &*state {
            RecordingState::Recording {
                session_id: active, ..
            } if active == session_id => {
                Some(f32::from(self.recorder.lock().take_peak()) / 32768.0)
            }
            _ => None,
        }
    }

    pub fn begin_transcription(&self, session_id: &str) -> Result<RecordedAudio, VoiceError> {
        let mut state = self.state.lock();
        let current = std::mem::replace(&mut *state, RecordingState::Idle);
        let (audio, model) = match current {
            RecordingState::Recording {
                session_id: active,
                model,
            } if active == session_id => (self.recorder.lock().stop()?, model),
            RecordingState::RecordingAtLimit {
                session_id: active,
                model,
                audio,
            } if active == session_id => (audio, model),
            other => {
                *state = other;
                return Err(VoiceError::new(
                    VoiceErrorCode::InvalidSession,
                    "This microphone session is no longer active.",
                ));
            }
        };
        *state = RecordingState::Transcribing {
            session_id: session_id.to_string(),
            model,
            cancelled: false,
        };
        Ok(audio)
    }

    pub fn transcribe(
        &self,
        session_id: &str,
        audio: RecordedAudio,
    ) -> Result<VoiceTranscript, VoiceError> {
        let model = match &*self.state.lock() {
            RecordingState::Transcribing {
                session_id: active,
                model,
                ..
            } if active == session_id => model.clone(),
            _ => {
                return Err(VoiceError::new(
                    VoiceErrorCode::InvalidSession,
                    "This microphone session is no longer active.",
                ));
            }
        };
        let duration_ms = audio.samples.len() as u64 * 1_000 / u64::from(audio.sample_rate);
        let result = self.recognizer.transcribe(&model.path, audio);
        let mut state = self.state.lock();
        let cancelled = matches!(
            &*state,
            RecordingState::Transcribing {
                session_id: active,
                cancelled: true,
                ..
            } if active == session_id
        );
        *state = RecordingState::Idle;
        if cancelled {
            return Err(VoiceError::new(
                VoiceErrorCode::Cancelled,
                "Voice transcription was cancelled.",
            ));
        }
        if result
            .as_ref()
            .is_err_and(|error| error.code == VoiceErrorCode::ModelCorrupt)
        {
            self.model_store.invalidate_model(&model.path);
        }
        let text = result?;
        Ok(VoiceTranscript {
            text,
            duration_ms,
            model_id: model.id.to_string(),
            model_revision: model.revision.to_string(),
        })
    }

    pub fn cancel_recording(&self, session_id: &str) -> Result<(), VoiceError> {
        let mut state = self.state.lock();
        match &mut *state {
            RecordingState::Recording {
                session_id: active, ..
            } if active == session_id => {
                self.recorder.lock().cancel();
                *state = RecordingState::Idle;
                Ok(())
            }
            RecordingState::RecordingAtLimit {
                session_id: active, ..
            } if active == session_id => {
                *state = RecordingState::Idle;
                Ok(())
            }
            RecordingState::Transcribing {
                session_id: active,
                cancelled,
                ..
            } if active == session_id => {
                *cancelled = true;
                Ok(())
            }
            _ => Err(VoiceError::new(
                VoiceErrorCode::InvalidSession,
                "This microphone session is no longer active.",
            )),
        }
    }

    pub fn stop_recording_at_limit(&self, session_id: &str) -> Result<bool, VoiceError> {
        let mut state = self.state.lock();
        let current = std::mem::replace(&mut *state, RecordingState::Idle);
        let model = match current {
            RecordingState::Recording {
                session_id: active,
                model,
            } if active == session_id => model,
            other => {
                *state = other;
                return Ok(false);
            }
        };
        let audio = match self.recorder.lock().stop() {
            Ok(audio) => audio,
            Err(error) => {
                *state = RecordingState::Idle;
                return Err(error);
            }
        };
        *state = RecordingState::RecordingAtLimit {
            session_id: session_id.to_string(),
            model,
            audio,
        };
        Ok(true)
    }

    pub fn abandon_transcription(&self, session_id: &str) {
        let mut state = self.state.lock();
        if matches!(
            &*state,
            RecordingState::Transcribing {
                session_id: active,
                ..
            } if active == session_id
        ) {
            *state = RecordingState::Idle;
        }
    }

    pub fn warm_model(&self) -> Result<(), VoiceError> {
        let model = self.model_store.active_model().ok_or_else(|| {
            VoiceError::new(
                VoiceErrorCode::ModelMissing,
                "The local voice model is not installed.",
            )
        })?;
        self.recognizer.warm(&model.path)
    }

    pub fn unload_model_if_idle(&self) {
        self.recognizer.unload_if_idle();
    }

    pub fn speak(&self, request_id: &str, text: &str) -> Result<(), VoiceError> {
        if !matches!(*self.state.lock(), RecordingState::Idle) {
            return Err(VoiceError::new(
                VoiceErrorCode::Busy,
                "Finish voice input before playing a response.",
            ));
        }
        if text.trim().is_empty() {
            return Err(VoiceError::new(
                VoiceErrorCode::SynthesisUnavailable,
                "There is no response text to speak.",
            ));
        }
        self.synthesizer.lock().speak(text)?;
        *self.active_speech_request.lock() = Some(request_id.to_string());
        Ok(())
    }

    pub fn stop_speaking(&self, request_id: Option<&str>) -> Result<(), VoiceError> {
        let mut active = self.active_speech_request.lock();
        if request_id.is_some_and(|requested| active.as_deref() != Some(requested)) {
            return Ok(());
        }
        self.synthesizer.lock().stop()?;
        *active = None;
        Ok(())
    }

    pub fn speech_finished(&self, request_id: &str) -> bool {
        let mut active = self.active_speech_request.lock();
        if active.as_deref() != Some(request_id) {
            return true;
        }
        if self.synthesizer.lock().is_speaking() {
            return false;
        }
        *active = None;
        true
    }

    pub fn recording_limit_delay() -> Duration {
        Duration::from_secs(u64::from(MAX_RECORDING_SECONDS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::types::VoiceActivity;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct FakeRecorder {
        active: bool,
    }

    impl AudioRecorder for FakeRecorder {
        fn start(&mut self) -> Result<(), VoiceError> {
            if self.active {
                return Err(VoiceError::new(VoiceErrorCode::Busy, "already recording"));
            }
            self.active = true;
            Ok(())
        }

        fn stop(&mut self) -> Result<RecordedAudio, VoiceError> {
            if !self.active {
                return Err(VoiceError::new(
                    VoiceErrorCode::InvalidSession,
                    "not recording",
                ));
            }
            self.active = false;
            Ok(RecordedAudio {
                samples: vec![1_000; 16_000],
                sample_rate: 16_000,
            })
        }

        fn cancel(&mut self) {
            self.active = false;
        }
    }

    struct FakeRecognizer;

    impl SpeechRecognizer for FakeRecognizer {
        fn warm(&self, _model_path: &Path) -> Result<(), VoiceError> {
            Ok(())
        }

        fn transcribe(
            &self,
            _model_path: &Path,
            _audio: RecordedAudio,
        ) -> Result<String, VoiceError> {
            Ok("A punctuated transcript.".to_string())
        }

        fn unload_if_idle(&self) {}
    }

    struct FakeSynthesizer {
        speaking: Arc<AtomicBool>,
    }

    impl SpeechSynthesizer for FakeSynthesizer {
        fn available(&self) -> bool {
            true
        }

        fn speak(&mut self, _text: &str) -> Result<(), VoiceError> {
            self.speaking.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn stop(&mut self) -> Result<(), VoiceError> {
            self.speaking.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn is_speaking(&self) -> bool {
            self.speaking.load(Ordering::SeqCst)
        }
    }

    fn test_manager() -> (tempfile::TempDir, VoiceManager, Arc<AtomicBool>) {
        let temp = tempfile::tempdir().expect("temp directory");
        VoiceModelStore::new(temp.path().to_path_buf()).install_placeholder_for_eval();
        let speaking = Arc::new(AtomicBool::new(false));
        let manager = VoiceManager::new_for_test(
            temp.path().to_path_buf(),
            Box::new(FakeRecorder { active: false }),
            Arc::new(FakeRecognizer),
            Box::new(FakeSynthesizer {
                speaking: Arc::clone(&speaking),
            }),
        );
        (temp, manager, speaking)
    }

    #[test]
    fn recording_transcription_returns_to_idle() {
        let (_temp, manager, _speaking) = test_manager();
        let session = manager.start_recording().expect("start recording");
        assert_eq!(manager.status().activity, VoiceActivity::Recording);
        assert_eq!(manager.take_input_level(&session.session_id), Some(0.0));
        assert_eq!(manager.take_input_level("other"), None);
        let audio = manager
            .begin_transcription(&session.session_id)
            .expect("begin transcription");
        assert_eq!(manager.status().activity, VoiceActivity::Transcribing);
        assert_eq!(manager.take_input_level(&session.session_id), None);
        let transcript = manager
            .transcribe(&session.session_id, audio)
            .expect("transcribe");
        assert_eq!(transcript.text, "A punctuated transcript.");
        assert_eq!(transcript.duration_ms, 1_000);
        assert_eq!(manager.status().activity, VoiceActivity::Idle);
    }

    #[test]
    fn rejects_competing_and_stale_sessions() {
        let (_temp, manager, _speaking) = test_manager();
        let session = manager.start_recording().expect("start recording");
        assert_eq!(
            manager.start_recording().expect_err("second start").code,
            VoiceErrorCode::Busy
        );
        assert_eq!(
            manager
                .begin_transcription("stale-session")
                .expect_err("stale stop")
                .code,
            VoiceErrorCode::InvalidSession
        );
        manager
            .cancel_recording(&session.session_id)
            .expect("cancel recording");
        assert_eq!(manager.status().activity, VoiceActivity::Idle);
    }

    #[test]
    fn cancellation_discards_an_in_flight_transcript() {
        let (_temp, manager, _speaking) = test_manager();
        let session = manager.start_recording().expect("start recording");
        let audio = manager
            .begin_transcription(&session.session_id)
            .expect("begin transcription");
        manager
            .cancel_recording(&session.session_id)
            .expect("cancel transcription");
        assert_eq!(
            manager
                .transcribe(&session.session_id, audio)
                .expect_err("cancelled transcript")
                .code,
            VoiceErrorCode::Cancelled
        );
        assert_eq!(manager.status().activity, VoiceActivity::Idle);
    }

    #[test]
    fn recording_limit_releases_the_microphone_and_keeps_audio_for_transcription() {
        let (_temp, manager, _speaking) = test_manager();
        let session = manager.start_recording().expect("start recording");
        assert!(manager
            .stop_recording_at_limit(&session.session_id)
            .expect("stop at limit"));
        assert_eq!(manager.status().activity, VoiceActivity::Recording);
        assert!(!manager
            .stop_recording_at_limit(&session.session_id)
            .expect("already stopped"));

        let audio = manager
            .begin_transcription(&session.session_id)
            .expect("use capped audio");
        let transcript = manager
            .transcribe(&session.session_id, audio)
            .expect("transcribe capped audio");
        assert_eq!(transcript.text, "A punctuated transcript.");
    }

    #[test]
    fn recording_stops_read_aloud_and_blocks_new_speech() {
        let (_temp, manager, speaking) = test_manager();
        manager.speak("answer", "Hello").expect("start speech");
        assert!(speaking.load(Ordering::SeqCst));
        let session = manager.start_recording().expect("start recording");
        assert!(!speaking.load(Ordering::SeqCst));
        assert_eq!(
            manager
                .speak("other", "Not while recording")
                .expect_err("speech while recording")
                .code,
            VoiceErrorCode::Busy
        );
        manager
            .cancel_recording(&session.session_id)
            .expect("cancel recording");
    }
}
