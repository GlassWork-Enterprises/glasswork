use super::types::{RecordedAudio, VoiceError, VoiceErrorCode};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

pub(crate) const MAX_RECORDING_SECONDS: u32 = 5 * 60;

pub(crate) trait AudioRecorder: Send {
    fn start(&mut self) -> Result<(), VoiceError>;
    fn stop(&mut self) -> Result<RecordedAudio, VoiceError>;
    fn cancel(&mut self);
    fn take_peak(&self) -> u16 {
        0
    }
}

pub(crate) struct CpalRecorder {
    commands: std::sync::mpsc::Sender<RecorderCommand>,
    active: Weak<Mutex<SampleBuffer>>,
}

#[derive(Default)]
struct SampleBuffer {
    samples: Vec<i16>,
    peak: u16,
}

struct ActiveRecording {
    _stream: cpal::Stream,
    samples: Arc<Mutex<SampleBuffer>>,
    sample_rate: u32,
    device_failed: Arc<AtomicBool>,
}

impl CpalRecorder {
    pub fn new() -> Self {
        let (commands, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("glasswork-microphone".to_string())
            .spawn(move || recorder_worker(receiver))
            .expect("spawn microphone worker");
        Self {
            commands,
            active: Weak::new(),
        }
    }
}

impl AudioRecorder for CpalRecorder {
    fn start(&mut self) -> Result<(), VoiceError> {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        self.commands
            .send(RecorderCommand::Start(reply))
            .map_err(|_| VoiceError::internal("The microphone worker stopped."))?;
        self.active = response
            .recv()
            .map_err(|_| VoiceError::internal("The microphone worker did not respond."))??;
        Ok(())
    }

    fn take_peak(&self) -> u16 {
        self.active
            .upgrade()
            .map_or(0, |buffer| std::mem::take(&mut buffer.lock().peak))
    }

    fn stop(&mut self) -> Result<RecordedAudio, VoiceError> {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        self.commands
            .send(RecorderCommand::Stop(reply))
            .map_err(|_| VoiceError::internal("The microphone worker stopped."))?;
        response
            .recv()
            .map_err(|_| VoiceError::internal("The microphone worker did not respond."))?
    }

    fn cancel(&mut self) {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        if self.commands.send(RecorderCommand::Cancel(reply)).is_ok() {
            let _ = response.recv();
        }
    }
}

enum RecorderCommand {
    Start(std::sync::mpsc::SyncSender<Result<Weak<Mutex<SampleBuffer>>, VoiceError>>),
    Stop(std::sync::mpsc::SyncSender<Result<RecordedAudio, VoiceError>>),
    Cancel(std::sync::mpsc::SyncSender<()>),
}

fn recorder_worker(receiver: std::sync::mpsc::Receiver<RecorderCommand>) {
    let mut active: Option<ActiveRecording> = None;
    while let Ok(command) = receiver.recv() {
        match command {
            RecorderCommand::Start(reply) => {
                let result = if active.is_some() {
                    Err(VoiceError::new(
                        VoiceErrorCode::Busy,
                        "The microphone is already recording.",
                    ))
                } else {
                    build_recording().map(|recording| {
                        let buffer = Arc::downgrade(&recording.samples);
                        active = Some(recording);
                        buffer
                    })
                };
                let _ = reply.send(result);
            }
            RecorderCommand::Stop(reply) => {
                let result = finish_recording(active.take());
                let _ = reply.send(result);
            }
            RecorderCommand::Cancel(reply) => {
                active.take();
                let _ = reply.send(());
            }
        }
    }
}

fn build_recording() -> Result<ActiveRecording, VoiceError> {
    let device = cpal::default_host().default_input_device().ok_or_else(|| {
        VoiceError::new(
            VoiceErrorCode::MicrophoneUnavailable,
            "No microphone is available.",
        )
    })?;
    let supported = device.default_input_config().map_err(map_device_error)?;
    let stream_config: cpal::StreamConfig = supported.clone().into();
    let channels = usize::from(stream_config.channels);
    let sample_rate = stream_config.sample_rate.0;
    let max_samples = sample_rate as usize * MAX_RECORDING_SECONDS as usize;
    let samples = Arc::new(Mutex::new(SampleBuffer {
        samples: Vec::with_capacity((sample_rate as usize * 30).min(max_samples)),
        peak: 0,
    }));
    let device_failed = Arc::new(AtomicBool::new(false));

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => {
            let target = Arc::clone(&samples);
            let error_flag = Arc::clone(&device_failed);
            device.build_input_stream(
                &stream_config,
                move |data: &[f32], _| push_f32(data, channels, max_samples, &target),
                move |error| handle_stream_error(error, &error_flag),
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let target = Arc::clone(&samples);
            let error_flag = Arc::clone(&device_failed);
            device.build_input_stream(
                &stream_config,
                move |data: &[i16], _| push_i16(data, channels, max_samples, &target),
                move |error| handle_stream_error(error, &error_flag),
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let target = Arc::clone(&samples);
            let error_flag = Arc::clone(&device_failed);
            device.build_input_stream(
                &stream_config,
                move |data: &[u16], _| push_u16(data, channels, max_samples, &target),
                move |error| handle_stream_error(error, &error_flag),
                None,
            )
        }
        format => {
            return Err(VoiceError::new(
                VoiceErrorCode::MicrophoneUnavailable,
                format!("The microphone sample format {format:?} is not supported."),
            ));
        }
    }
    .map_err(map_build_stream_error)?;
    stream.play().map_err(|error| {
        VoiceError::new(
            VoiceErrorCode::MicrophoneDenied,
            format!("Could not start the microphone: {error}"),
        )
    })?;
    Ok(ActiveRecording {
        _stream: stream,
        samples,
        sample_rate,
        device_failed,
    })
}

fn finish_recording(active: Option<ActiveRecording>) -> Result<RecordedAudio, VoiceError> {
    let active = active.ok_or_else(|| {
        VoiceError::new(
            VoiceErrorCode::InvalidSession,
            "There is no active microphone recording.",
        )
    })?;
    if active.device_failed.load(Ordering::SeqCst) {
        return Err(VoiceError::new(
            VoiceErrorCode::MicrophoneUnavailable,
            "The microphone disconnected while recording.",
        ));
    }
    let samples = active.samples.lock().samples.clone();
    Ok(RecordedAudio {
        samples,
        sample_rate: active.sample_rate,
    })
}

fn handle_stream_error(error: cpal::StreamError, flag: &AtomicBool) {
    flag.store(true, Ordering::SeqCst);
    tracing::warn!("Microphone stream failed: {error}");
}

fn push_f32(data: &[f32], channels: usize, max_samples: usize, target: &Mutex<SampleBuffer>) {
    push_frames(data, channels, max_samples, target, |sample| {
        (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
    });
}

fn push_i16(data: &[i16], channels: usize, max_samples: usize, target: &Mutex<SampleBuffer>) {
    push_frames(data, channels, max_samples, target, |sample| sample);
}

fn push_u16(data: &[u16], channels: usize, max_samples: usize, target: &Mutex<SampleBuffer>) {
    push_frames(data, channels, max_samples, target, |sample| {
        (i32::from(sample) - 32_768) as i16
    });
}

fn push_frames<T: Copy>(
    data: &[T],
    channels: usize,
    max_samples: usize,
    target: &Mutex<SampleBuffer>,
    convert: impl Fn(T) -> i16,
) {
    if channels == 0 {
        return;
    }
    let mut output = target.lock();
    for frame in data.chunks_exact(channels) {
        if output.samples.len() >= max_samples {
            break;
        }
        let sum = frame
            .iter()
            .map(|sample| i64::from(convert(*sample)))
            .sum::<i64>();
        let sample = (sum / channels as i64) as i16;
        output.peak = output.peak.max(sample.unsigned_abs());
        output.samples.push(sample);
    }
}

fn map_device_error(error: cpal::DefaultStreamConfigError) -> VoiceError {
    VoiceError::new(
        VoiceErrorCode::MicrophoneUnavailable,
        format!("Could not read the microphone configuration: {error}"),
    )
}

fn map_build_stream_error(error: cpal::BuildStreamError) -> VoiceError {
    let code = match error {
        cpal::BuildStreamError::DeviceNotAvailable => VoiceErrorCode::MicrophoneUnavailable,
        _ => VoiceErrorCode::MicrophoneDenied,
    };
    VoiceError::new(code, format!("Could not access the microphone: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmixes_stereo_and_caps_output() {
        let output = Mutex::new(SampleBuffer::default());
        push_i16(&[100, 300, -300, 100, 500, 500], 2, 2, &output);
        let buffer = output.lock();
        assert_eq!(buffer.samples, [200, -100]);
        assert_eq!(buffer.peak, 200);
    }

    #[test]
    fn meter_reads_one_peak_per_interval_and_releases_the_buffer() {
        let samples = Arc::new(Mutex::new(SampleBuffer::default()));
        let mut recorder = CpalRecorder::new();
        recorder.active = Arc::downgrade(&samples);
        push_i16(&[100, i16::MIN, 300], 1, 3, &samples);
        assert_eq!(recorder.take_peak(), 32768);
        assert_eq!(recorder.take_peak(), 0);
        drop(samples);
        assert!(recorder.active.upgrade().is_none());
    }

    #[test]
    fn converts_unsigned_samples_around_zero() {
        let output = Mutex::new(SampleBuffer::default());
        push_u16(&[0, 32_768, u16::MAX], 1, 3, &output);
        assert_eq!(&output.lock().samples, &[i16::MIN, 0, i16::MAX]);
    }
}
