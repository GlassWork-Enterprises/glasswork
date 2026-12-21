use super::types::{VoiceError, VoiceErrorCode};

pub(crate) trait SpeechSynthesizer: Send {
    fn available(&self) -> bool;
    fn speak(&mut self, text: &str) -> Result<(), VoiceError>;
    fn stop(&mut self) -> Result<(), VoiceError>;
    fn is_speaking(&self) -> bool;
}

pub(crate) struct SystemSpeechSynthesizer {
    engine: Option<tts::Tts>,
}

impl SystemSpeechSynthesizer {
    pub fn new() -> Self {
        let engine = match tts::Tts::default() {
            Ok(engine) => Some(engine),
            Err(error) => {
                tracing::info!("Local speech synthesis is unavailable: {error}");
                None
            }
        };
        Self { engine }
    }
}

impl SpeechSynthesizer for SystemSpeechSynthesizer {
    fn available(&self) -> bool {
        self.engine.is_some()
    }

    fn speak(&mut self, text: &str) -> Result<(), VoiceError> {
        let engine = self.engine.as_mut().ok_or_else(|| {
            VoiceError::new(
                VoiceErrorCode::SynthesisUnavailable,
                "Local speech synthesis is not available on this computer.",
            )
        })?;
        engine.speak(text, true).map_err(|error| {
            VoiceError::new(
                VoiceErrorCode::SynthesisUnavailable,
                format!("Could not speak the response: {error}"),
            )
        })?;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), VoiceError> {
        let Some(engine) = self.engine.as_mut() else {
            return Ok(());
        };
        if !engine.supported_features().stop {
            return Ok(());
        }
        engine.stop().map_err(|error| {
            VoiceError::new(
                VoiceErrorCode::SynthesisUnavailable,
                format!("Could not stop spoken audio: {error}"),
            )
        })?;
        Ok(())
    }

    fn is_speaking(&self) -> bool {
        self.engine
            .as_ref()
            .and_then(|engine| engine.is_speaking().ok())
            .unwrap_or(false)
    }
}
