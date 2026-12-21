use super::types::{RecordedAudio, VoiceError, VoiceErrorCode};
use parking_lot::Mutex;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const TARGET_SAMPLE_RATE: u32 = 16_000;
const MODEL_IDLE_TTL: Duration = Duration::from_secs(5 * 60);
const MIN_AUDIO_RMS: f32 = 0.002;
static INSTALL_WHISPER_LOGGING: Once = Once::new();

pub(crate) trait SpeechRecognizer: Send + Sync {
    fn warm(&self, model_path: &Path) -> Result<(), VoiceError>;
    fn transcribe(&self, model_path: &Path, audio: RecordedAudio) -> Result<String, VoiceError>;
    fn unload_if_idle(&self);
}

struct LoadedModel {
    path: PathBuf,
    context: WhisperContext,
    last_used: Instant,
}

pub(crate) struct WhisperRecognizer {
    loaded: Mutex<Option<LoadedModel>>,
}

impl WhisperRecognizer {
    pub fn new() -> Self {
        Self {
            loaded: Mutex::new(None),
        }
    }

    fn with_model<T>(
        &self,
        model_path: &Path,
        operation: impl FnOnce(&WhisperContext) -> Result<T, VoiceError>,
    ) -> Result<T, VoiceError> {
        let mut loaded = self.loaded.lock();
        if loaded
            .as_ref()
            .is_none_or(|current| current.path != model_path)
        {
            *loaded = Some(load_model(model_path)?);
        }
        let current = loaded.as_mut().expect("model loaded above");
        current.last_used = Instant::now();
        operation(&current.context)
    }
}

impl SpeechRecognizer for WhisperRecognizer {
    fn warm(&self, model_path: &Path) -> Result<(), VoiceError> {
        self.with_model(model_path, |_| Ok(()))
    }

    fn transcribe(&self, model_path: &Path, audio: RecordedAudio) -> Result<String, VoiceError> {
        let samples = prepare_audio(audio)?;
        if root_mean_square(&samples) < MIN_AUDIO_RMS {
            return Err(VoiceError::new(
                VoiceErrorCode::NoSpeech,
                "No speech was detected.",
            ));
        }
        self.with_model(model_path, |context| transcribe_samples(context, &samples))
    }

    fn unload_if_idle(&self) {
        let mut loaded = self.loaded.lock();
        if loaded
            .as_ref()
            .is_some_and(|model| model.last_used.elapsed() >= MODEL_IDLE_TTL)
        {
            *loaded = None;
        }
    }
}

pub(crate) fn validate_model(path: &Path) -> Result<(), VoiceError> {
    load_model(path).map(|_| ())
}

fn load_model(path: &Path) -> Result<LoadedModel, VoiceError> {
    INSTALL_WHISPER_LOGGING.call_once(whisper_rs::install_logging_hooks);
    if !path.is_file() {
        return Err(VoiceError::new(
            VoiceErrorCode::ModelMissing,
            "The local voice model is not installed.",
        ));
    }
    let path_text = path.to_str().ok_or_else(|| {
        VoiceError::new(
            VoiceErrorCode::ModelCorrupt,
            "The voice model path is not valid UTF-8.",
        )
    })?;
    let context = WhisperContext::new_with_params(path_text, WhisperContextParameters::default())
        .map_err(|error| {
        VoiceError::new(
            VoiceErrorCode::ModelCorrupt,
            format!("The voice model could not be loaded: {error}"),
        )
    })?;
    Ok(LoadedModel {
        path: path.to_path_buf(),
        context,
        last_used: Instant::now(),
    })
}

fn transcribe_samples(context: &WhisperContext, samples: &[f32]) -> Result<String, VoiceError> {
    let mut state = context.create_state().map_err(|error| {
        VoiceError::internal(format!("Create voice recognition state: {error}"))
    })?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("en"));
    params.set_translate(false);
    params.set_no_context(true);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);
    params.set_n_threads(
        std::thread::available_parallelism().map_or(4, |threads| threads.get().clamp(1, 8) as i32),
    );
    state
        .full(params, samples)
        .map_err(|error| VoiceError::internal(format!("Transcribe microphone audio: {error}")))?;

    let text = state
        .as_iter()
        .map(|segment| segment.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let normalized = normalize_transcript(&text);
    if normalized.is_empty() || is_no_speech_transcript(&normalized) {
        return Err(VoiceError::new(
            VoiceErrorCode::NoSpeech,
            "No speech was detected.",
        ));
    }
    Ok(normalized)
}

fn is_no_speech_transcript(input: &str) -> bool {
    input.trim().eq_ignore_ascii_case("[BLANK_AUDIO]")
}

fn prepare_audio(audio: RecordedAudio) -> Result<Vec<f32>, VoiceError> {
    let input = audio
        .samples
        .into_iter()
        .map(|sample| sample as f32 / i16::MAX as f32)
        .collect::<Vec<_>>();
    if input.is_empty() {
        return Err(VoiceError::new(
            VoiceErrorCode::NoSpeech,
            "No speech was recorded.",
        ));
    }
    if audio.sample_rate == TARGET_SAMPLE_RATE {
        return Ok(input);
    }

    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let ratio = TARGET_SAMPLE_RATE as f64 / audio.sample_rate as f64;
    let mut resampler =
        SincFixedIn::<f32>::new(ratio, 1.0, params, input.len(), 1).map_err(|error| {
            VoiceError::internal(format!("Configure microphone resampling: {error}"))
        })?;
    let mut output = resampler
        .process(&[input], None)
        .map_err(|error| VoiceError::internal(format!("Resample microphone audio: {error}")))?;
    Ok(output.pop().unwrap_or_default())
}

fn root_mean_square(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mean_square =
        samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    mean_square.sqrt()
}

pub(crate) fn normalize_transcript(input: &str) -> String {
    input
        .chars()
        .filter(|character| !character.is_control() || character.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_only_whitespace_and_controls() {
        assert_eq!(
            normalize_transcript("  Hello,\nworld!\u{0}  Keep-this. "),
            "Hello, world! Keep-this."
        );
    }

    #[test]
    fn rejects_whispers_blank_audio_sentinel() {
        assert!(is_no_speech_transcript("[BLANK_AUDIO]"));
        assert!(is_no_speech_transcript("  [blank_audio]  "));
        assert!(!is_no_speech_transcript("Please type [BLANK_AUDIO] here."));
    }

    #[test]
    fn converts_sixteen_kilohertz_without_resampling() {
        let prepared = prepare_audio(RecordedAudio {
            samples: vec![i16::MIN, 0, i16::MAX],
            sample_rate: TARGET_SAMPLE_RATE,
        })
        .expect("prepare audio");
        assert_eq!(prepared.len(), 3);
        assert_eq!(prepared[1], 0.0);
    }

    #[test]
    fn resamples_common_microphone_rates() {
        for sample_rate in [44_100, 48_000] {
            let samples = vec![1_000_i16; sample_rate as usize];
            let prepared = prepare_audio(RecordedAudio {
                samples,
                sample_rate,
            })
            .expect("resample audio");
            assert!((15_900..=16_100).contains(&prepared.len()));
        }
    }

    #[test]
    fn rejects_silence_before_loading_a_model() {
        let recognizer = WhisperRecognizer::new();
        let error = recognizer
            .transcribe(
                Path::new("model-should-not-be-loaded.bin"),
                RecordedAudio {
                    samples: vec![4; TARGET_SAMPLE_RATE as usize],
                    sample_rate: TARGET_SAMPLE_RATE,
                },
            )
            .expect_err("near-silence must not be transcribed");
        assert_eq!(error.code, VoiceErrorCode::NoSpeech);
    }

    #[test]
    #[ignore = "requires GLASSWORK_VOICE_MODEL and GLASSWORK_VOICE_WAV"]
    fn transcribes_the_opt_in_voice_fixture() {
        let model = std::env::var("GLASSWORK_VOICE_MODEL").expect("GLASSWORK_VOICE_MODEL");
        let wav = std::env::var("GLASSWORK_VOICE_WAV").expect("GLASSWORK_VOICE_WAV");
        let mut reader = hound::WavReader::open(wav).expect("open voice fixture");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1, "fixture must be mono");
        assert_eq!(
            spec.bits_per_sample, 16,
            "fixture must use signed 16-bit PCM"
        );
        let samples = reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .expect("read voice fixture");
        let recognizer = WhisperRecognizer::new();
        let transcript = recognizer
            .transcribe(
                Path::new(&model),
                RecordedAudio {
                    samples,
                    sample_rate: spec.sample_rate,
                },
            )
            .expect("transcribe voice fixture");
        assert!(
            transcript.to_ascii_lowercase().contains("fellow americans"),
            "unexpected transcript: {transcript}"
        );
    }
}
