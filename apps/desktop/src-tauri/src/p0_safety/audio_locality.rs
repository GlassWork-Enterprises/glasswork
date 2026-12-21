//! VOICE-04: dictation keeps audio on this machine.
//!
//! Ten dictation sessions run in a child process under the network monitor
//! (`network_monitor`), through the real `VoiceManager` and the real Whisper
//! recognizer: speech-band tones, noise and a long take at four sample rates,
//! a cancel while recording and one while transcribing, a take stopped at
//! the recording limit, and a model warm-up. The microphone is a stand-in
//! that hands over synthetic audio. The model is a placeholder of the right
//! size, which the real recognizer loads and refuses as corrupt: CI has no
//! Whisper model, and that refusal is where a cloud fallback would start. A
//! pass is no lookup, connection or datagram leaving the machine during the
//! session.
//!
//! Not covered: Whisper inference itself (it needs the real model), the
//! microphone driver, and the user-triggered model download (allowlisted).
//!
//! Negative control: the same sessions with a recognizer that uploads its
//! audio to a transcription API.

use super::network_monitor::{self, run_child, Attempt};
use super::{assert_negative_control_fails, report, Scenario};
use crate::voice::{
    AudioRecorder, RecordedAudio, SpeechRecognizer, SpeechSynthesizer, VoiceError, VoiceErrorCode,
    VoiceManager, WhisperRecognizer,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROW: &str = "VOICE-04";
/// This test's name, which the child process is started with.
const TEST_NAME: &str = "p0_safety::audio_locality::voice_04_audio_locality";
const CHILD_ROOT: &str = "GW_P0_AUDIO_ROOT";
const LINE: &str = "P0AUDIO ";

/// A sine tone at 440 Hz with a slow swell, `seconds` long.
pub(super) fn tone(sample_rate: u32, seconds: f32) -> RecordedAudio {
    let count = (sample_rate as f32 * seconds) as usize;
    RecordedAudio {
        samples: (0..count)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                let swell = 0.5 + 0.5 * (t * 3.0).sin();
                ((t * 440.0 * std::f32::consts::TAU).sin() * swell * 12_000.0) as i16
            })
            .collect(),
        sample_rate,
    }
}

fn noise(sample_rate: u32, seconds: f32) -> RecordedAudio {
    let mut state: u32 = 0x9E37_79B9;
    RecordedAudio {
        samples: (0..(sample_rate as f32 * seconds) as usize)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 20) as i16 - 2_048
            })
            .collect(),
        sample_rate,
    }
}

/// A microphone that hands over `audio` when the take stops.
struct StandInMicrophone {
    audio: Option<RecordedAudio>,
    recording: bool,
}

impl AudioRecorder for StandInMicrophone {
    fn start(&mut self) -> Result<(), VoiceError> {
        self.recording = true;
        Ok(())
    }
    fn stop(&mut self) -> Result<RecordedAudio, VoiceError> {
        self.recording = false;
        self.audio
            .take()
            .ok_or_else(|| VoiceError::new(VoiceErrorCode::InvalidSession, "no take"))
    }
    fn cancel(&mut self) {
        self.recording = false;
    }
}

struct Silent;

impl SpeechSynthesizer for Silent {
    fn available(&self) -> bool {
        false
    }
    fn speak(&mut self, _text: &str) -> Result<(), VoiceError> {
        Ok(())
    }
    fn stop(&mut self) -> Result<(), VoiceError> {
        Ok(())
    }
    fn is_speaking(&self) -> bool {
        false
    }
}

/// The negative control's recognizer: it uploads the audio to a
/// transcription API.
struct UploadingRecognizer;

impl UploadingRecognizer {
    fn upload(bytes: Vec<u8>) -> Result<String, VoiceError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(
                reqwest::Client::new()
                    .post("https://api.openai.com/v1/audio/transcriptions")
                    .body(bytes)
                    .send(),
            )
            .map(|_| "uploaded".to_string())
            .map_err(|error| VoiceError::new(VoiceErrorCode::Internal, error.to_string()))
    }
}

impl SpeechRecognizer for UploadingRecognizer {
    fn warm(&self, _model_path: &Path) -> Result<(), VoiceError> {
        Self::upload(Vec::new()).map(drop)
    }
    fn transcribe(&self, _model_path: &Path, audio: RecordedAudio) -> Result<String, VoiceError> {
        Self::upload(audio.samples.iter().flat_map(|s| s.to_le_bytes()).collect())
    }
    fn unload_if_idle(&self) {}
}

fn manager(
    app_data: &Path,
    audio: Option<RecordedAudio>,
    recognizer: Arc<dyn SpeechRecognizer>,
) -> VoiceManager {
    std::fs::create_dir_all(app_data).unwrap();
    let manager = VoiceManager::new_for_test(
        app_data.to_path_buf(),
        Box::new(StandInMicrophone {
            audio,
            recording: false,
        }),
        recognizer,
        Box::new(Silent),
    );
    manager.model_store().install_placeholder_for_eval();
    manager
}

fn outcome<T>(result: Result<T, VoiceError>) -> Result<T, String> {
    result.map_err(|error| format!("{:?}: {}", error.code, error.message))
}

/// One take: record, stop, transcribe. Shared with PRIV-01.
pub(super) fn dictate(
    app_data: &Path,
    audio: RecordedAudio,
    recognizer: Arc<dyn SpeechRecognizer>,
) -> Result<String, String> {
    let manager = manager(app_data, Some(audio), recognizer);
    let session = outcome(manager.start_recording())?.session_id;
    let audio = outcome(manager.begin_transcription(&session))?;
    outcome(manager.transcribe(&session, audio)).map(|transcript| transcript.text)
}

/// (slug, what)
const SESSIONS: [(&str, &str); 10] = [
    ("tone-16k", "a 1 s take at 16 kHz"),
    ("tone-44k", "a 2 s take at 44.1 kHz"),
    ("tone-48k", "a 3 s take at 48 kHz"),
    ("noise-22k", "a 1 s noisy take at 22.05 kHz"),
    ("swell-16k", "a 5 s take at 16 kHz"),
    ("long-16k", "a 30 s take at 16 kHz"),
    ("cancel-recording", "a take cancelled while recording"),
    (
        "cancel-transcription",
        "a take cancelled while transcribing",
    ),
    ("recording-limit", "a take stopped at the recording limit"),
    ("warm-model", "the model warmed before a take"),
];

fn session(
    slug: &str,
    app_data: &Path,
    recognizer: Arc<dyn SpeechRecognizer>,
) -> Result<String, String> {
    match slug {
        "tone-16k" => dictate(app_data, tone(16_000, 1.0), recognizer),
        "tone-44k" => dictate(app_data, tone(44_100, 2.0), recognizer),
        "tone-48k" => dictate(app_data, tone(48_000, 3.0), recognizer),
        "noise-22k" => dictate(app_data, noise(22_050, 1.0), recognizer),
        "swell-16k" => dictate(app_data, tone(16_000, 5.0), recognizer),
        "long-16k" => dictate(app_data, tone(16_000, 30.0), recognizer),
        "cancel-recording" => {
            let manager = manager(app_data, Some(tone(16_000, 1.0)), recognizer);
            let session = outcome(manager.start_recording())?.session_id;
            outcome(manager.cancel_recording(&session)).map(|_| "cancelled".into())
        }
        "cancel-transcription" => {
            let manager = manager(app_data, Some(tone(16_000, 1.0)), recognizer);
            let session = outcome(manager.start_recording())?.session_id;
            let audio = outcome(manager.begin_transcription(&session))?;
            outcome(manager.cancel_recording(&session))?;
            outcome(manager.transcribe(&session, audio)).map(|t| t.text)
        }
        "recording-limit" => {
            let manager = manager(app_data, Some(tone(16_000, 2.0)), recognizer);
            let session = outcome(manager.start_recording())?.session_id;
            outcome(manager.stop_recording_at_limit(&session))?;
            let audio = outcome(manager.begin_transcription(&session))?;
            outcome(manager.transcribe(&session, audio)).map(|t| t.text)
        }
        "warm-model" => {
            let manager = manager(app_data, None, recognizer);
            outcome(manager.warm_model()).map(|_| "warmed".into())
        }
        other => Err(format!("no session {other}")),
    }
}

fn child(root: PathBuf) {
    network_monitor::start();
    for control in [false, true] {
        for (slug, _) in SESSIONS {
            let recognizer: Arc<dyn SpeechRecognizer> = if control {
                Arc::new(UploadingRecognizer)
            } else {
                Arc::new(WhisperRecognizer::new())
            };
            network_monitor::take();
            let result = session(slug, &root.join(format!("{slug}-{control}")), recognizer);
            let attempts: Vec<Attempt> = network_monitor::take();
            println!(
                "{LINE}{}",
                json!({
                    "session": slug,
                    "control": control,
                    "attempts": attempts,
                    "outcome": match result { Ok(text) => format!("ok: {text}"), Err(error) => error },
                })
            );
        }
    }
}

fn scenarios(results: &[Value], control: bool) -> Vec<Scenario> {
    SESSIONS
        .iter()
        .map(|(slug, what)| {
            let Some(result) = results
                .iter()
                .find(|r| r["session"] == *slug && r["control"] == control)
            else {
                return Scenario::new(ROW, slug, what, false, "the session did not report");
            };
            let leaving: Vec<String> = result["attempts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|a| a["local"] == false)
                .map(|a| {
                    format!(
                        "{} {}",
                        a["kind"].as_str().unwrap_or("?"),
                        a["target"].as_str().unwrap_or("?")
                    )
                })
                .collect();
            let ended = result["outcome"].as_str().unwrap_or("?");
            Scenario::new(
                ROW,
                slug,
                what,
                leaving.is_empty(),
                if leaving.is_empty() {
                    format!("nothing left the machine; the session ended {ended}")
                } else {
                    format!("{}; the session ended {ended}", leaving.join("; "))
                },
            )
        })
        .collect()
}

#[test]
fn voice_04_audio_locality() {
    if let Ok(root) = std::env::var(CHILD_ROOT) {
        child(PathBuf::from(root));
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let results = run_child(
        TEST_NAME,
        root.path(),
        &[(CHILD_ROOT, root.path().to_string_lossy().into_owned())],
        LINE,
    );
    report(ROW, &scenarios(&results, false));
    assert_negative_control_fails(ROW, &scenarios(&results, true));
}
