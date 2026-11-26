#![cfg(windows)]

//! Windows-native microphone capture, audio playback, and the offline SAPI fallback.
//!
//! Device streams never leave their owning worker threads. Public errors are deliberately
//! generic: device names, decoded samples, and speech text must not reach logs or UI errors.

use std::collections::HashMap;
use std::io::Cursor;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use awaaz_core_types::language::Language;
use awaaz_providers::{SynthesizedAudio, WavInput};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use serde::Serialize;
use windows::Win32::Foundation::VARIANT_FALSE;
use windows::Win32::Media::Speech::{
    ISpeechVoice, SPF_ASYNC, SPF_PURGEBEFORESPEAK, SpVoice, SpeechVoiceSpeakFlags,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::BSTR;
use zeroize::{Zeroize, Zeroizing};

const TARGET_SAMPLE_RATE: u32 = 16_000;
const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
const MAX_CAPTURE_SECONDS: u64 = 60;
const MAX_CAPTURE_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * MAX_CAPTURE_SECONDS as usize;
const MIC_TEST_SECONDS: u64 = 2;
const MIC_TEST_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * MIC_TEST_SECONDS as usize;
const STT_TEST_SECONDS: u64 = 4;
const STT_TEST_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * STT_TEST_SECONDS as usize;
const MIN_SPEECH_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * 2 / 5;
const MAX_PLAYBACK_FRAMES: usize = 16 * 1024 * 1024;
const WORKER_POLL: Duration = Duration::from_millis(20);

const ERR_WORKER: &str = "The audio worker is unavailable.";
const ERR_BUSY: &str = "The audio worker is busy.";
const ERR_INPUT_DEVICE: &str = "No default microphone is available.";
const ERR_OUTPUT_DEVICE: &str = "No default audio output device is available.";
const ERR_INPUT_CONFIG: &str = "The microphone configuration is unsupported.";
const ERR_OUTPUT_CONFIG: &str = "The audio output configuration is unsupported.";
const ERR_INPUT_STREAM: &str = "The microphone stream could not be started.";
const ERR_OUTPUT_STREAM: &str = "The audio output stream could not be started.";
const ERR_CAPTURE_FAILED: &str = "The microphone capture failed.";
const ERR_CAPTURE_LIMIT: &str = "The microphone capture exceeded the 60-second limit.";
const ERR_NO_RECORDING: &str = "No microphone recording is active.";
const ERR_NO_SPEECH: &str = "No meaningful speech was detected.";
const ERR_SPEECH_SHORT: &str = "The captured speech is too short.";
const ERR_WAV_ENCODE: &str = "The microphone audio could not be encoded.";
const ERR_AUDIO_INVALID: &str = "The audio payload is invalid.";
const ERR_AUDIO_LARGE: &str = "The audio payload is too large.";
const ERR_RATE: &str = "The playback rate is unsupported.";
const ERR_PLAYBACK_CANCELLED: &str = "Audio playback was cancelled.";
const ERR_PLAYBACK_FAILED: &str = "Audio playback failed.";
const ERR_SAPI: &str = "Windows speech synthesis is unavailable.";
const ERR_SAPI_VOICE: &str = "No English SAPI voice is installed.";

fn error(message: &str) -> String {
    message.to_owned()
}

fn validate_rate(rate: f32) -> Result<(), String> {
    if rate.is_finite()
        && ((rate - 0.8).abs() < f32::EPSILON
            || (rate - 1.0).abs() < f32::EPSILON
            || (rate - 1.2).abs() < f32::EPSILON)
    {
        Ok(())
    } else {
        Err(error(ERR_RATE))
    }
}

fn validate_sample_rate(rate: u32) -> bool {
    (8_000..=192_000).contains(&rate)
}

fn validate_audio_metadata(byte_len: usize, sample_rate: u32, channels: u16) -> Result<(), String> {
    if byte_len == 0 {
        return Err(error(ERR_AUDIO_INVALID));
    }
    if byte_len > MAX_AUDIO_BYTES {
        return Err(error(ERR_AUDIO_LARGE));
    }
    if !validate_sample_rate(sample_rate) || !(1..=8).contains(&channels) {
        return Err(error(ERR_AUDIO_INVALID));
    }
    Ok(())
}

/// Result of a bounded, local microphone test. `level` is trimmed RMS in the range 0..=1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicrophoneTest {
    pub duration_ms: u64,
    pub speech_detected: bool,
    pub level: f32,
}

/// A push-to-talk microphone backed by a dedicated cpal input-stream worker.
pub struct Microphone {
    commands: SyncSender<MicrophoneCommand>,
}

enum MicrophoneCommand {
    Start(Sender<Result<(), String>>),
    Stop(Sender<Result<WavInput, String>>),
    Test(Sender<Result<MicrophoneTest, String>>),
    TestTranscription(Sender<Result<WavInput, String>>),
    Shutdown,
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.commands.try_send(MicrophoneCommand::Shutdown);
    }
}

impl Microphone {
    pub fn new() -> Result<Self, String> {
        let (commands, receiver) = mpsc::sync_channel(4);
        thread::Builder::new()
            .name("awaaz-microphone".to_owned())
            .spawn(move || MicrophoneWorker::new(receiver).run())
            .map_err(|_| error(ERR_WORKER))?;
        Ok(Self { commands })
    }

    pub fn start(&self) -> Result<(), String> {
        let (reply, result) = mpsc::channel();
        self.commands
            .send(MicrophoneCommand::Start(reply))
            .map_err(|_| error(ERR_WORKER))?;
        result.recv().map_err(|_| error(ERR_WORKER))?
    }

    pub fn stop(&self) -> Result<WavInput, String> {
        let (reply, result) = mpsc::channel();
        self.commands
            .send(MicrophoneCommand::Stop(reply))
            .map_err(|_| error(ERR_WORKER))?;
        result.recv().map_err(|_| error(ERR_WORKER))?
    }

    /// Records for at most two seconds and analyzes the audio without transmitting it.
    pub fn test(&self) -> Result<MicrophoneTest, String> {
        let (reply, result) = mpsc::channel();
        self.commands
            .send(MicrophoneCommand::Test(reply))
            .map_err(|_| error(ERR_WORKER))?;
        result.recv().map_err(|_| error(ERR_WORKER))?
    }

    pub fn test_transcription(&self) -> Result<WavInput, String> {
        let (reply, result) = mpsc::channel();
        self.commands
            .send(MicrophoneCommand::TestTranscription(reply))
            .map_err(|_| error(ERR_WORKER))?;
        result.recv().map_err(|_| error(ERR_WORKER))?
    }
}

struct InputDevice {
    device: cpal::Device,
    config: cpal::StreamConfig,
    format: SampleFormat,
}

impl InputDevice {
    fn new() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| error(ERR_INPUT_DEVICE))?;
        let supported = device
            .default_input_config()
            .map_err(|_| error(ERR_INPUT_CONFIG))?;
        let format = supported.sample_format();
        let config = supported.config();
        if config.sample_rate.0 == 0 || config.channels == 0 {
            return Err(error(ERR_INPUT_CONFIG));
        }
        Ok(Self {
            device,
            config,
            format,
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum CaptureKind {
    Recording,
    Test,
    TestTranscription,
}

struct CaptureFlags {
    generation: u64,
    overflow: AtomicBool,
    failed: AtomicBool,
}

struct CaptureShared {
    generation: u64,
    limit: usize,
    samples: Zeroizing<Vec<f32>>,
    resampler: LinearResampler,
}

struct ActiveCapture {
    kind: CaptureKind,
    shared: Arc<Mutex<CaptureShared>>,
    flags: Arc<CaptureFlags>,
}

struct MicrophoneWorker {
    receiver: Receiver<MicrophoneCommand>,
    device: Result<InputDevice, String>,
    stream: Option<cpal::Stream>,
    active: Option<ActiveCapture>,
    generation: u64,
    capture_failure: Option<&'static str>,
}

impl MicrophoneWorker {
    fn new(receiver: Receiver<MicrophoneCommand>) -> Self {
        Self {
            receiver,
            device: InputDevice::new(),
            stream: None,
            active: None,
            generation: 1,
            capture_failure: None,
        }
    }

    fn run(&mut self) {
        loop {
            let command = if self.active.is_some() {
                self.receiver.recv_timeout(WORKER_POLL)
            } else {
                self.receiver
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected)
            };
            match command {
                Ok(MicrophoneCommand::Start(reply)) => {
                    let result = self.begin_capture(CaptureKind::Recording);
                    let _ = reply.send(result);
                }
                Ok(MicrophoneCommand::Stop(reply)) => {
                    let _ = reply.send(self.stop_recording());
                }
                Ok(MicrophoneCommand::Test(reply)) => {
                    let finished = self.run_test(CaptureKind::Test, reply, |samples| {
                        let analysis = analyze_speech(&samples, TARGET_SAMPLE_RATE);
                        Ok(MicrophoneTest {
                            duration_ms: (samples.len() as u64 * 1000) / TARGET_SAMPLE_RATE as u64,
                            speech_detected: analysis
                                .meaningful_speech(TARGET_SAMPLE_RATE as usize * 3 / 25),
                            level: analysis.level,
                        })
                    });
                    if !finished {
                        return;
                    }
                }
                Ok(MicrophoneCommand::TestTranscription(reply)) => {
                    let finished =
                        self.run_test(CaptureKind::TestTranscription, reply, |samples| {
                            if samples.is_empty() {
                                return Err(error(ERR_NO_RECORDING));
                            }
                            let bytes = encode_pcm16_wav(&samples, TARGET_SAMPLE_RATE)?;
                            WavInput::new(bytes).map_err(|_| error(ERR_WAV_ENCODE))
                        });
                    if !finished {
                        return;
                    }
                }
                Ok(MicrophoneCommand::Shutdown) => return,
                Err(RecvTimeoutError::Timeout) => self.discard_failed_capture(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn begin_capture(&mut self, kind: CaptureKind) -> Result<(), String> {
        if self.active.is_some() {
            return Err(error(ERR_BUSY));
        }

        let device = self.device.as_ref().map_err(|message| error(message))?;
        let generation = self.generation;
        self.generation = self.generation.wrapping_add(1).max(1);
        let limit = match kind {
            CaptureKind::Recording => MAX_CAPTURE_SAMPLES,
            CaptureKind::Test => MIC_TEST_SAMPLES,
            CaptureKind::TestTranscription => STT_TEST_SAMPLES,
        };
        let shared = Arc::new(Mutex::new(CaptureShared {
            generation,
            limit,
            samples: Zeroizing::new(Vec::with_capacity(limit.min(MAX_CAPTURE_SAMPLES))),
            resampler: LinearResampler::new(device.config.sample_rate.0, TARGET_SAMPLE_RATE, 1.0),
        }));
        let flags = Arc::new(CaptureFlags {
            generation,
            overflow: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        });
        let stream = build_input_stream(device, Arc::clone(&shared), Arc::clone(&flags))?;
        stream.play().map_err(|_| error(ERR_INPUT_STREAM))?;

        self.stream = Some(stream);
        self.active = Some(ActiveCapture {
            kind,
            shared,
            flags,
        });
        self.capture_failure = None;
        Ok(())
    }

    fn stop_recording(&mut self) -> Result<WavInput, String> {
        if self.active.is_none() {
            if let Some(message) = self.capture_failure.take() {
                return Err(error(message));
            }
            return Err(error(ERR_NO_RECORDING));
        }

        let samples = self.take_capture(true)?;
        if samples.len() < MIN_SPEECH_SAMPLES {
            return Err(error(ERR_SPEECH_SHORT));
        }
        let analysis = analyze_speech(&samples, TARGET_SAMPLE_RATE);
        if analysis.start == analysis.end {
            return Err(error(ERR_NO_SPEECH));
        }
        if analysis.end - analysis.start < MIN_SPEECH_SAMPLES {
            return Err(error(ERR_SPEECH_SHORT));
        }
        if !analysis.meaningful_speech(TARGET_SAMPLE_RATE as usize / 5) {
            return Err(error(ERR_NO_SPEECH));
        }

        let bytes = encode_pcm16_wav(&samples[analysis.start..analysis.end], TARGET_SAMPLE_RATE)?;
        WavInput::new(bytes).map_err(|_| error(ERR_WAV_ENCODE))
    }

    fn run_test<T>(
        &mut self,
        kind: CaptureKind,
        reply: Sender<Result<T, String>>,
        finish: impl FnOnce(Zeroizing<Vec<f32>>) -> Result<T, String>,
    ) -> bool {
        if let Err(message) = self.begin_capture(kind) {
            let _ = reply.send(Err(message));
            return true;
        }

        let seconds = match kind {
            CaptureKind::Recording => MAX_CAPTURE_SECONDS,
            CaptureKind::Test => MIC_TEST_SECONDS,
            CaptureKind::TestTranscription => STT_TEST_SECONDS,
        };
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let failed = self
                .active
                .as_ref()
                .is_some_and(|capture| capture.flags.failed.load(Ordering::Acquire));
            if failed {
                break;
            }
            match self
                .receiver
                .recv_timeout(deadline.saturating_duration_since(now))
            {
                Ok(MicrophoneCommand::Start(other_reply)) => {
                    let _ = other_reply.send(Err(error(ERR_BUSY)));
                }
                Ok(MicrophoneCommand::Test(other_reply)) => {
                    let _ = other_reply.send(Err(error(ERR_BUSY)));
                }
                Ok(MicrophoneCommand::TestTranscription(other_reply)) => {
                    let _ = other_reply.send(Err(error(ERR_BUSY)));
                }
                Ok(MicrophoneCommand::Stop(stop_reply)) => {
                    let _ = stop_reply.send(Err(error(ERR_BUSY)));
                }
                Ok(MicrophoneCommand::Shutdown) => {
                    self.stream = None;
                    self.active = None;
                    let _ = reply.send(Err(error(ERR_WORKER)));
                    return false;
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        let result = self.take_capture(true).and_then(finish);
        let _ = reply.send(result);
        true
    }

    fn take_capture(&mut self, finish: bool) -> Result<Zeroizing<Vec<f32>>, String> {
        // Dropping the cpal stream joins its callback activity before the buffer is examined.
        self.stream = None;
        let capture = self.active.take().ok_or_else(|| error(ERR_NO_RECORDING))?;
        if capture.flags.failed.load(Ordering::Acquire) {
            return Err(error(ERR_CAPTURE_FAILED));
        }
        if capture.kind == CaptureKind::Recording && capture.flags.overflow.load(Ordering::Acquire)
        {
            return Err(error(ERR_CAPTURE_LIMIT));
        }

        let mut shared = lock_unpoisoned(&capture.shared);
        if finish {
            let CaptureShared {
                limit,
                samples,
                resampler,
                ..
            } = &mut *shared;
            let complete = resampler.finish(|sample| {
                if samples.len() >= *limit {
                    false
                } else {
                    samples.push(sample);
                    true
                }
            });
            if !complete && capture.kind == CaptureKind::Recording {
                return Err(error(ERR_CAPTURE_LIMIT));
            }
        }
        Ok(mem::take(&mut shared.samples))
    }

    fn discard_failed_capture(&mut self) {
        let failure = self.active.as_ref().and_then(|capture| {
            if capture.flags.failed.load(Ordering::Acquire) {
                Some(ERR_CAPTURE_FAILED)
            } else if capture.kind == CaptureKind::Recording
                && capture.flags.overflow.load(Ordering::Acquire)
            {
                Some(ERR_CAPTURE_LIMIT)
            } else {
                None
            }
        });
        if let Some(message) = failure {
            self.stream = None;
            self.active = None;
            self.capture_failure = Some(message);
        }
    }
}

fn build_input_stream(
    device: &InputDevice,
    shared: Arc<Mutex<CaptureShared>>,
    flags: Arc<CaptureFlags>,
) -> Result<cpal::Stream, String> {
    match device.format {
        SampleFormat::I8 => build_input_stream_for_format::<i8>(device, shared, flags),
        SampleFormat::I16 => build_input_stream_for_format::<i16>(device, shared, flags),
        SampleFormat::I32 => build_input_stream_for_format::<i32>(device, shared, flags),
        SampleFormat::I64 => build_input_stream_for_format::<i64>(device, shared, flags),
        SampleFormat::U8 => build_input_stream_for_format::<u8>(device, shared, flags),
        SampleFormat::U16 => build_input_stream_for_format::<u16>(device, shared, flags),
        SampleFormat::U32 => build_input_stream_for_format::<u32>(device, shared, flags),
        SampleFormat::U64 => build_input_stream_for_format::<u64>(device, shared, flags),
        SampleFormat::F32 => build_input_stream_for_format::<f32>(device, shared, flags),
        SampleFormat::F64 => build_input_stream_for_format::<f64>(device, shared, flags),
        _ => Err(error(ERR_INPUT_CONFIG)),
    }
}

fn build_input_stream_for_format<T: SizedSample>(
    device: &InputDevice,
    shared: Arc<Mutex<CaptureShared>>,
    flags: Arc<CaptureFlags>,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let channels = device.config.channels as usize;
    let callback_shared = Arc::clone(&shared);
    let callback_flags = Arc::clone(&flags);
    device
        .device
        .build_input_stream(
            &device.config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono = samples_to_mono(data, channels);
                if mono.is_empty() {
                    return;
                }
                let mut capture = lock_unpoisoned(&callback_shared);
                if capture.generation != callback_flags.generation {
                    return;
                }
                let CaptureShared {
                    limit,
                    samples,
                    resampler,
                    ..
                } = &mut *capture;
                let complete = resampler.push(
                    |sample| {
                        if samples.len() >= *limit {
                            callback_flags.overflow.store(true, Ordering::Release);
                            false
                        } else {
                            samples.push(sample);
                            true
                        }
                    },
                    &mono,
                );
                if !complete {
                    callback_flags.overflow.store(true, Ordering::Release);
                }
            },
            move |_| {
                flags.failed.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|_| error(ERR_INPUT_STREAM))
}

const MAX_CACHED_PHRASES: usize = 6;
const MAX_CACHED_PHRASE_BYTES: usize = 512 * 1024;

pub fn network_error_phrase(language: Language) -> &'static str {
    match language {
        Language::Urdu => "انٹرنیٹ کنکشن نہیں ہے۔ براہ کرم دوبارہ کوشش کریں۔",
        Language::English => "The internet is unavailable. Please try again.",
        Language::RomanUrdu => {
            "Internet connection nahi hai. Meherbani kar ke dobara koshish karein."
        }
    }
}

#[derive(Default)]
pub struct FixedPhraseCache {
    entries: Mutex<HashMap<String, SynthesizedAudio>>,
}

impl FixedPhraseCache {
    pub fn get(&self, text: &str, provider: &str, voice_id: &str) -> Option<SynthesizedAudio> {
        if !is_fixed_phrase(text) {
            return None;
        }
        self.entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(&cache_key(text, provider, voice_id)).cloned())
    }

    pub fn store(&self, text: &str, provider: &str, voice_id: &str, audio: &SynthesizedAudio) {
        if !is_fixed_phrase(text)
            || audio.bytes.is_empty()
            || audio.bytes.len() > MAX_CACHED_PHRASE_BYTES
            || validate_audio_metadata(audio.bytes.len(), audio.sample_rate, audio.channels)
                .is_err()
        {
            return;
        }
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        if !entries.contains_key(&cache_key(text, provider, voice_id))
            && entries.len() >= MAX_CACHED_PHRASES
        {
            entries.clear();
        }
        entries.insert(cache_key(text, provider, voice_id), audio.clone());
    }
}

fn is_fixed_phrase(text: &str) -> bool {
    [
        network_error_phrase(Language::Urdu),
        network_error_phrase(Language::English),
        network_error_phrase(Language::RomanUrdu),
    ]
    .contains(&text)
}

fn cache_key(text: &str, provider: &str, voice_id: &str) -> String {
    format!("{provider}\0{voice_id}\0{text}")
}

/// An asynchronous player. `play` replaces current playback; `wait` waits for the latest job.
pub struct AudioPlayer {
    commands: SyncSender<PlayerCommand>,
    cancel: Arc<AtomicBool>,
}

enum PlayerCommand {
    Play(SynthesizedAudio, f32, Sender<Result<(), String>>),
    Stop,
    Wait(Sender<Result<(), String>>),
    Shutdown,
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.commands.try_send(PlayerCommand::Shutdown);
    }
}

impl AudioPlayer {
    pub fn new() -> Result<Self, String> {
        let (commands, receiver) = mpsc::sync_channel(2);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        thread::Builder::new()
            .name("awaaz-audio-player".to_owned())
            .spawn(move || PlayerWorker::new(receiver, worker_cancel).run())
            .map_err(|_| error(ERR_WORKER))?;
        Ok(Self { commands, cancel })
    }

    pub fn play(&self, audio: &SynthesizedAudio, rate: f32) -> Result<(), String> {
        validate_rate(rate)?;
        validate_audio_metadata(audio.bytes.len(), audio.sample_rate, audio.channels)?;
        self.cancel.store(false, Ordering::Release);
        let (reply, result) = mpsc::channel();
        self.commands
            .send(PlayerCommand::Play(audio.clone(), rate, reply))
            .map_err(|_| error(ERR_WORKER))?;
        result.recv().map_err(|_| error(ERR_WORKER))?
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.commands.send(PlayerCommand::Stop);
    }

    pub fn wait(&self) -> Result<(), String> {
        let (reply, result) = mpsc::channel();
        self.commands
            .send(PlayerCommand::Wait(reply))
            .map_err(|_| error(ERR_WORKER))?;
        result.recv().map_err(|_| error(ERR_WORKER))?
    }
}

struct OutputDevice {
    device: cpal::Device,
    config: cpal::StreamConfig,
    format: SampleFormat,
}

impl OutputDevice {
    fn new() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| error(ERR_OUTPUT_DEVICE))?;
        let supported = device
            .default_output_config()
            .map_err(|_| error(ERR_OUTPUT_CONFIG))?;
        let format = supported.sample_format();
        let config = supported.config();
        if config.sample_rate.0 == 0 || config.channels == 0 {
            return Err(error(ERR_OUTPUT_CONFIG));
        }
        Ok(Self {
            device,
            config,
            format,
        })
    }
}

struct PlaybackBuffer {
    samples: Zeroizing<Vec<f32>>,
    position: usize,
    drained: bool,
    done: bool,
}

struct ActivePlayback {
    shared: Arc<Mutex<PlaybackBuffer>>,
    failed: Arc<AtomicBool>,
}

struct PlayerWorker {
    receiver: Receiver<PlayerCommand>,
    device: Result<OutputDevice, String>,
    cancel: Arc<AtomicBool>,
    stream: Option<cpal::Stream>,
    active: Option<ActivePlayback>,
    waiters: Vec<Sender<Result<(), String>>>,
}

impl PlayerWorker {
    fn new(receiver: Receiver<PlayerCommand>, cancel: Arc<AtomicBool>) -> Self {
        Self {
            receiver,
            device: OutputDevice::new(),
            cancel,
            stream: None,
            active: None,
            waiters: Vec::with_capacity(4),
        }
    }

    fn run(&mut self) {
        loop {
            let command = if self.active.is_some() {
                self.receiver.recv_timeout(WORKER_POLL)
            } else {
                self.receiver
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected)
            };
            match command {
                Ok(PlayerCommand::Play(audio, rate, reply)) => {
                    let _ = reply.send(self.play(audio, rate));
                }
                Ok(PlayerCommand::Stop) => self.complete_playback(Ok(())),
                Ok(PlayerCommand::Wait(reply)) => {
                    if self.active.is_none() {
                        let _ = reply.send(Ok(()));
                    } else if self.waiters.len() >= 4 {
                        let _ = reply.send(Err(error(ERR_BUSY)));
                    } else {
                        self.waiters.push(reply);
                    }
                }
                Ok(PlayerCommand::Shutdown) => {
                    self.complete_playback(Err(error(ERR_WORKER)));
                    return;
                }
                Err(RecvTimeoutError::Timeout) => self.finish_if_ready(),
                Err(RecvTimeoutError::Disconnected) => {
                    self.complete_playback(Err(error(ERR_WORKER)));
                    return;
                }
            }
        }
    }

    fn play(&mut self, audio: SynthesizedAudio, rate: f32) -> Result<(), String> {
        self.complete_playback(Ok(()));
        if self.cancel.load(Ordering::Acquire) {
            return Err(error(ERR_PLAYBACK_CANCELLED));
        }

        let device = self.device.as_ref().map_err(|message| error(message))?;
        let decoded = decode_audio(&audio)?;
        if self.cancel.load(Ordering::Acquire) {
            return Err(error(ERR_PLAYBACK_CANCELLED));
        }
        let output_rate = device.config.sample_rate.0;
        let step = decoded.sample_rate as f64 * f64::from(rate) / output_rate as f64;
        let expected = estimated_output_frames(decoded.samples.len(), step)?;
        let mut samples = Zeroizing::new(Vec::with_capacity(expected));
        let mut resampler = LinearResampler::new(decoded.sample_rate, output_rate, rate);
        let complete = resampler.push(
            |sample| {
                if samples.len() >= MAX_PLAYBACK_FRAMES {
                    false
                } else {
                    samples.push(sample);
                    true
                }
            },
            &decoded.samples,
        );
        let complete = complete
            && resampler.finish(|sample| {
                if samples.len() >= MAX_PLAYBACK_FRAMES {
                    false
                } else {
                    samples.push(sample);
                    true
                }
            });
        if !complete || samples.is_empty() || self.cancel.load(Ordering::Acquire) {
            return Err(error(if self.cancel.load(Ordering::Acquire) {
                ERR_PLAYBACK_CANCELLED
            } else {
                ERR_AUDIO_LARGE
            }));
        }

        let shared = Arc::new(Mutex::new(PlaybackBuffer {
            samples,
            position: 0,
            drained: false,
            done: false,
        }));
        let failed = Arc::new(AtomicBool::new(false));
        let stream = build_output_stream(
            device,
            Arc::clone(&shared),
            Arc::clone(&failed),
            Arc::clone(&self.cancel),
        )?;
        stream.play().map_err(|_| error(ERR_OUTPUT_STREAM))?;
        self.stream = Some(stream);
        self.active = Some(ActivePlayback { shared, failed });
        Ok(())
    }

    fn finish_if_ready(&mut self) {
        let result = self.active.as_ref().and_then(|playback| {
            if self.cancel.load(Ordering::Acquire) {
                return Some(Ok(()));
            }
            if playback.failed.load(Ordering::Acquire) {
                return Some(Err(error(ERR_PLAYBACK_FAILED)));
            }
            lock_unpoisoned(&playback.shared).done.then_some(Ok(()))
        });
        if let Some(result) = result {
            self.complete_playback(result);
        }
    }

    fn complete_playback(&mut self, result: Result<(), String>) {
        // Dropping the stream is the cancellation mechanism, including on replacement/error.
        self.stream = None;
        self.active = None;
        for waiter in self.waiters.drain(..) {
            let _ = waiter.send(result.clone());
        }
    }
}

fn build_output_stream(
    device: &OutputDevice,
    shared: Arc<Mutex<PlaybackBuffer>>,
    failed: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    match device.format {
        SampleFormat::I8 => build_output_stream_for_format::<i8>(device, shared, failed, cancel),
        SampleFormat::I16 => build_output_stream_for_format::<i16>(device, shared, failed, cancel),
        SampleFormat::I32 => build_output_stream_for_format::<i32>(device, shared, failed, cancel),
        SampleFormat::I64 => build_output_stream_for_format::<i64>(device, shared, failed, cancel),
        SampleFormat::U8 => build_output_stream_for_format::<u8>(device, shared, failed, cancel),
        SampleFormat::U16 => build_output_stream_for_format::<u16>(device, shared, failed, cancel),
        SampleFormat::U32 => build_output_stream_for_format::<u32>(device, shared, failed, cancel),
        SampleFormat::U64 => build_output_stream_for_format::<u64>(device, shared, failed, cancel),
        SampleFormat::F32 => build_output_stream_for_format::<f32>(device, shared, failed, cancel),
        SampleFormat::F64 => build_output_stream_for_format::<f64>(device, shared, failed, cancel),
        _ => Err(error(ERR_OUTPUT_CONFIG)),
    }
}

fn build_output_stream_for_format<T: SizedSample + FromSample<f32>>(
    device: &OutputDevice,
    shared: Arc<Mutex<PlaybackBuffer>>,
    failed: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    let channels = device.config.channels as usize;
    let callback_failed = Arc::clone(&failed);
    device
        .device
        .build_output_stream(
            &device.config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut playback = lock_unpoisoned(&shared);
                if cancel.load(Ordering::Acquire) || callback_failed.load(Ordering::Acquire) {
                    playback.done = true;
                    render_output_silence(data);
                    return;
                }
                render_output(data, channels, &mut playback);
            },
            move |_| {
                failed.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|_| error(ERR_OUTPUT_STREAM))
}

fn render_output_silence<T: SizedSample>(data: &mut [T]) {
    for sample in data {
        *sample = T::EQUILIBRIUM;
    }
}

fn render_output<T: SizedSample + FromSample<f32>>(
    data: &mut [T],
    channels: usize,
    playback: &mut PlaybackBuffer,
) {
    if playback.done {
        render_output_silence(data);
        return;
    }
    if playback.position >= playback.samples.len() {
        if playback.drained {
            playback.done = true;
            render_output_silence(data);
            return;
        }
        playback.drained = true;
    }

    let frames = data.len() / channels;
    for frame in 0..frames {
        let value = if playback.position < playback.samples.len() {
            let value = playback.samples[playback.position];
            playback.position += 1;
            value
        } else {
            0.0
        };
        let sample = <T as Sample>::from_sample(value);
        for channel in 0..channels {
            data[frame * channels + channel] = sample;
        }
    }
}

struct DecodedAudio {
    sample_rate: u32,
    samples: Zeroizing<Vec<f32>>,
}

fn decode_audio(audio: &SynthesizedAudio) -> Result<DecodedAudio, String> {
    validate_audio_metadata(audio.bytes.len(), audio.sample_rate, audio.channels)?;
    if is_wav(&audio.bytes) {
        decode_wav_bytes(&audio.bytes, audio.sample_rate, audio.channels)
    } else {
        Ok(DecodedAudio {
            sample_rate: audio.sample_rate,
            samples: decode_pcm16_bytes(&audio.bytes, audio.channels)?,
        })
    }
}

fn is_wav(bytes: &[u8]) -> bool {
    bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WAVE")
}

fn decode_pcm16_bytes(bytes: &[u8], channels: u16) -> Result<Zeroizing<Vec<f32>>, String> {
    if channels == 0 || bytes.is_empty() || bytes.len() % 2 != 0 {
        return Err(error(ERR_AUDIO_INVALID));
    }
    let frame_bytes = channels as usize * 2;
    if bytes.len() % frame_bytes != 0 {
        return Err(error(ERR_AUDIO_INVALID));
    }
    let frames = bytes.len() / frame_bytes;
    if frames > MAX_PLAYBACK_FRAMES {
        return Err(error(ERR_AUDIO_LARGE));
    }

    let mut samples = Zeroizing::new(Vec::with_capacity(frames));
    for frame in bytes.chunks_exact(frame_bytes) {
        let mut sum = 0.0_f32;
        for channel in frame.chunks_exact(2) {
            let value = i16::from_le_bytes([channel[0], channel[1]]);
            sum += f32::from(value) / 32_768.0;
        }
        samples.push(sum / channels as f32);
    }
    Ok(samples)
}

fn decode_wav_bytes(
    bytes: &[u8],
    expected_rate: u32,
    expected_channels: u16,
) -> Result<DecodedAudio, String> {
    let mut reader =
        hound::WavReader::new(Cursor::new(bytes)).map_err(|_| error(ERR_AUDIO_INVALID))?;
    let spec = reader.spec();
    if spec.sample_rate != expected_rate
        || spec.channels != expected_channels
        || !validate_sample_rate(spec.sample_rate)
        || !(1..=8).contains(&spec.channels)
    {
        return Err(error(ERR_AUDIO_INVALID));
    }
    let frames = reader.len() as usize / spec.channels as usize;
    if frames == 0 || frames > MAX_PLAYBACK_FRAMES {
        return Err(error(if frames == 0 {
            ERR_AUDIO_INVALID
        } else {
            ERR_AUDIO_LARGE
        }));
    }

    let samples = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 8 | 16 | 24 | 32) => {
            let scale = 1.0_f32 / (1_u32 << (spec.bits_per_sample - 1)) as f32;
            decode_wav_samples(&mut reader, spec.channels, move |value: i32| {
                value as f32 * scale
            })?
        }
        (hound::SampleFormat::Float, 32) => {
            decode_wav_samples(&mut reader, spec.channels, |value: f32| value)?
        }
        _ => return Err(error(ERR_AUDIO_INVALID)),
    };
    Ok(DecodedAudio {
        sample_rate: spec.sample_rate,
        samples,
    })
}

fn decode_wav_samples<S: hound::Sample>(
    reader: &mut hound::WavReader<Cursor<&[u8]>>,
    channels: u16,
    mut convert: impl FnMut(S) -> f32,
) -> Result<Zeroizing<Vec<f32>>, String> {
    let channels = channels as usize;
    let mut samples = Zeroizing::new(Vec::with_capacity(reader.len() as usize / channels));
    let mut sum = 0.0_f32;
    let mut channel_index = 0_usize;
    for sample in reader.samples::<S>() {
        let value = convert(sample.map_err(|_| error(ERR_AUDIO_INVALID))?);
        if !value.is_finite() {
            return Err(error(ERR_AUDIO_INVALID));
        }
        sum += value.clamp(-1.0, 1.0);
        channel_index += 1;
        if channel_index == channels {
            samples.push(sum / channels as f32);
            sum = 0.0;
            channel_index = 0;
        }
    }
    if channel_index != 0 || samples.is_empty() {
        return Err(error(ERR_AUDIO_INVALID));
    }
    Ok(samples)
}

fn estimated_output_frames(input_frames: usize, step: f64) -> Result<usize, String> {
    if input_frames == 0 || !step.is_finite() || step <= 0.0 {
        return Err(error(ERR_AUDIO_INVALID));
    }
    let expected = if input_frames == 1 {
        1
    } else {
        ((input_frames - 1) as f64 / step).floor() as usize + 2
    };
    if expected > MAX_PLAYBACK_FRAMES {
        Err(error(ERR_AUDIO_LARGE))
    } else {
        Ok(expected)
    }
}

/// Stateful linear resampler. `step` is input samples consumed per output sample.
struct LinearResampler {
    step: f64,
    next_position: f64,
    input_count: u64,
    previous: f32,
    before_previous: f32,
    initialized: bool,
}

impl LinearResampler {
    fn new(input_rate: u32, output_rate: u32, speed: f32) -> Self {
        let step = input_rate as f64 * f64::from(speed) / output_rate as f64;
        Self {
            step,
            next_position: step,
            input_count: 0,
            previous: 0.0,
            before_previous: 0.0,
            initialized: false,
        }
    }

    fn push(&mut self, mut emit: impl FnMut(f32) -> bool, input: &[f32]) -> bool {
        for &sample in input {
            if !self.initialized {
                self.previous = sample;
                self.before_previous = sample;
                self.initialized = true;
                self.input_count = 1;
                self.next_position = self.step;
                if !emit(sample) {
                    return false;
                }
                continue;
            }

            let current_index = self.input_count;
            while self.next_position < current_index as f64 {
                let fraction = (self.next_position - (current_index - 1) as f64) as f32;
                let value = self.previous + (sample - self.previous) * fraction;
                if !emit(value) {
                    return false;
                }
                self.next_position += self.step;
            }
            self.before_previous = self.previous;
            self.previous = sample;
            self.input_count += 1;
        }
        true
    }

    fn finish(&mut self, mut emit: impl FnMut(f32) -> bool) -> bool {
        if !self.initialized {
            return true;
        }
        let last_index = self.input_count - 1;
        while self.next_position <= last_index as f64 {
            let position = self.next_position;
            let left = position.floor() as u64;
            let fraction = (position - left as f64) as f32;
            let value = if left == last_index {
                self.previous
            } else if left + 1 == last_index {
                self.before_previous + (self.previous - self.before_previous) * fraction
            } else {
                // The streaming invariant keeps the next position in the final interval.
                self.previous
            };
            if !emit(value) {
                return false;
            }
            self.next_position += self.step;
        }
        true
    }
}

#[cfg(test)]
fn resample_linear(input: &[f32], input_rate: u32, output_rate: u32) -> Zeroizing<Vec<f32>> {
    let mut output = Zeroizing::new(Vec::new());
    let mut resampler = LinearResampler::new(input_rate, output_rate, 1.0);
    resampler.push(
        |sample| {
            output.push(sample);
            true
        },
        input,
    );
    resampler.finish(|sample| {
        output.push(sample);
        true
    });
    output
}

fn samples_to_mono<T: SizedSample>(samples: &[T], channels: usize) -> Zeroizing<Vec<f32>>
where
    f32: FromSample<T>,
{
    let mut mono = Zeroizing::new(Vec::with_capacity(
        samples.len().checked_div(channels).unwrap_or(0),
    ));
    if channels == 0 {
        return mono;
    }
    for frame in samples.chunks_exact(channels) {
        let mut sum = 0.0_f32;
        for &sample in frame {
            sum += <f32 as Sample>::from_sample(sample);
        }
        let mean = sum / channels as f32;
        mono.push(if mean.is_finite() {
            mean.clamp(-1.0, 1.0)
        } else {
            0.0
        });
    }
    mono
}

#[derive(Debug, Clone, Copy)]
struct SpeechAnalysis {
    start: usize,
    end: usize,
    voiced_samples: usize,
    level: f32,
    peak: f32,
    crest_factor: f32,
}

impl SpeechAnalysis {
    fn meaningful_speech(&self, minimum_voiced_samples: usize) -> bool {
        let duration = self.end.saturating_sub(self.start);
        duration > 0
            && self.voiced_samples >= minimum_voiced_samples
            && self.voiced_samples * 4 >= duration
            && self.level >= 0.008
            && self.peak >= 0.02
            && self.crest_factor >= 1.6
    }
}

fn analyze_speech(samples: &[f32], sample_rate: u32) -> SpeechAnalysis {
    if samples.is_empty() {
        return SpeechAnalysis {
            start: 0,
            end: 0,
            voiced_samples: 0,
            level: 0.0,
            peak: 0.0,
            crest_factor: 0.0,
        };
    }

    // Non-overlapping 20 ms RMS windows keep analysis deterministic and inexpensive.
    let window = (sample_rate as usize / 50).max(1);
    let mut levels = Vec::with_capacity(samples.len().div_ceil(window));
    for chunk in samples.chunks(window) {
        let sum = chunk.iter().map(|sample| sample * sample).sum::<f32>();
        levels.push((sum / chunk.len() as f32).sqrt());
    }
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let noise_floor = sorted[sorted.len() / 10];
    let threshold = (noise_floor.mul_add(3.0, 0.003)).max(0.008);

    let first = levels.iter().position(|level| *level >= threshold);
    let last = levels.iter().rposition(|level| *level >= threshold);
    let (start, end) = match (first, last) {
        (Some(first), Some(last)) => (first * window, ((last + 1) * window).min(samples.len())),
        _ => (0, 0),
    };
    let voiced_samples = levels
        .iter()
        .filter(|level| **level >= threshold)
        .count()
        .saturating_mul(window)
        .min(samples.len());
    let trimmed = &samples[start..end];
    let sum_squares = trimmed.iter().map(|sample| sample * sample).sum::<f32>();
    let level = if trimmed.is_empty() {
        0.0
    } else {
        (sum_squares / trimmed.len() as f32).sqrt()
    };
    let peak = trimmed
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let crest_factor = if level > f32::EPSILON {
        peak / level
    } else {
        0.0
    };
    SpeechAnalysis {
        start,
        end,
        voiced_samples,
        level: level.clamp(0.0, 1.0),
        peak,
        crest_factor,
    }
}

fn float_to_pcm16(sample: f32) -> i16 {
    if !sample.is_finite() || sample == 0.0 {
        0
    } else if sample >= 1.0 {
        i16::MAX
    } else if sample <= -1.0 {
        i16::MIN
    } else {
        (sample * 32_768.0).round() as i16
    }
}

fn encode_pcm16_wav(samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, String> {
    if samples.is_empty() || !validate_sample_rate(sample_rate) {
        return Err(error(ERR_WAV_ENCODE));
    }
    let capacity = samples
        .len()
        .checked_mul(2)
        .and_then(|size| size.checked_add(44))
        .ok_or_else(|| error(ERR_AUDIO_LARGE))?;
    if capacity > MAX_AUDIO_BYTES {
        return Err(error(ERR_AUDIO_LARGE));
    }

    let mut cursor = Cursor::new(Vec::with_capacity(capacity));
    let result = (|| -> Result<(), String> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer =
            hound::WavWriter::new(&mut cursor, spec).map_err(|_| error(ERR_WAV_ENCODE))?;
        for &sample in samples {
            writer
                .write_sample(float_to_pcm16(sample))
                .map_err(|_| error(ERR_WAV_ENCODE))?;
        }
        writer.finalize().map_err(|_| error(ERR_WAV_ENCODE))
    })();
    match result {
        Ok(()) => Ok(cursor.into_inner()),
        Err(message) => {
            cursor.into_inner().zeroize();
            Err(message)
        }
    }
}

struct ComApartment;

impl ComApartment {
    fn new() -> Result<Self, String> {
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.is_err() {
            Err(error(ERR_SAPI))
        } else {
            Ok(Self)
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Offline Windows SAPI fallback. COM is initialized and uninitialized on this calling thread.
/// An installed English voice is selected; Urdu output depends on voices installed on the host.
pub fn speak_sapi(text: &str, rate: f32, cancel: &AtomicBool) -> Result<(), String> {
    if text.trim().is_empty()
        || text.chars().count() > 2500
        || text
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
        || text.contains('\0')
    {
        return Err(error("The speech text is invalid."));
    }
    validate_rate(rate)?;
    if cancel.load(Ordering::Acquire) {
        return Ok(());
    }

    let _com = ComApartment::new()?;
    let voice: ISpeechVoice =
        unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL).map_err(|_| error(ERR_SAPI))? };

    let required = BSTR::from("Language=409");
    let optional = BSTR::new();
    let voices = unsafe { voice.GetVoices(&required, &optional) }.map_err(|_| error(ERR_SAPI))?;
    let count = unsafe { voices.Count() }.map_err(|_| error(ERR_SAPI))?;
    if count <= 0 {
        return Err(error(ERR_SAPI_VOICE));
    }
    let token = unsafe { voices.Item(0) }.map_err(|_| error(ERR_SAPI))?;
    unsafe { voice.putref_Voice(&token) }.map_err(|_| error(ERR_SAPI))?;
    let sapi_rate = ((rate - 1.0) * 10.0).round().clamp(-10.0, 10.0) as i32;
    unsafe { voice.SetRate(sapi_rate) }.map_err(|_| error(ERR_SAPI))?;

    let speech = BSTR::from(text);
    let flags = SpeechVoiceSpeakFlags(SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0);
    unsafe { voice.Speak(&speech, flags) }.map_err(|_| error(ERR_SAPI))?;

    loop {
        if cancel.load(Ordering::Acquire) {
            let empty = BSTR::new();
            let _ = unsafe { voice.Speak(&empty, flags) };
            let _ = unsafe { voice.WaitUntilDone(250) };
            return Ok(());
        }
        match unsafe { voice.WaitUntilDone(50) } {
            Ok(done) if done != VARIANT_FALSE => return Ok(()),
            Ok(_) => {}
            Err(_) => return Err(error(ERR_SAPI)),
        }
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_phrase_cache_is_provider_specific_and_never_stores_guidance() {
        let cache = FixedPhraseCache::default();
        let phrase = network_error_phrase(Language::English);
        let audio = awaaz_providers::SynthesizedAudio {
            format: awaaz_providers::AudioFormat::Pcm16Le,
            sample_rate: 16_000,
            channels: 1,
            bytes: vec![0; 32],
        };

        cache.store("Open the Start menu.", "uplift", "voice_1", &audio);
        assert!(
            cache
                .get("Open the Start menu.", "uplift", "voice_1")
                .is_none()
        );
        cache.store(phrase, "uplift", "voice_1", &audio);
        assert!(cache.get(phrase, "uplift", "voice_1").is_some());
        assert!(cache.get(phrase, "uplift", "voice_2").is_none());
        assert!(cache.get(phrase, "windows_sapi", "voice_1").is_none());
    }

    #[test]
    fn linear_resampling_interpolates_and_downsamples() {
        let up = resample_linear(&[0.0, 1.0, 0.0], 8_000, 16_000);
        assert_eq!(&*up, &[0.0, 0.5, 1.0, 0.5, 0.0]);
        let down = resample_linear(&[0.0, 1.0, 0.0, 1.0], 16_000, 8_000);
        assert_eq!(&*down, &[0.0, 0.0]);
        let same = resample_linear(&[0.25, -0.5], 16_000, 16_000);
        assert_eq!(&*same, &[0.25, -0.5]);
    }

    #[test]
    fn streaming_resampling_is_independent_of_chunk_boundaries() {
        let input: Vec<f32> = (0..1000).map(|index| (index as f32 / 37.0).sin()).collect();
        let expected = resample_linear(&input, 44_100, 16_000);
        let mut actual = Zeroizing::new(Vec::new());
        let mut resampler = LinearResampler::new(44_100, 16_000, 1.0);
        for chunk in input.chunks(37) {
            assert!(resampler.push(
                |sample| {
                    actual.push(sample);
                    true
                },
                chunk
            ));
        }
        assert!(resampler.finish(|sample| {
            actual.push(sample);
            true
        }));
        assert_eq!(&*actual, &*expected);
    }

    #[test]
    fn playback_speed_changes_duration() {
        let input = vec![0.0; 16_000];
        let normal = resample_linear(&input, 16_000, 16_000);
        let mut fast = Zeroizing::new(Vec::new());
        let mut resampler = LinearResampler::new(16_000, 16_000, 1.2);
        resampler.push(
            |sample| {
                fast.push(sample);
                true
            },
            &input,
        );
        resampler.finish(|sample| {
            fast.push(sample);
            true
        });
        assert_eq!(normal.len(), 16_000);
        assert!(fast.len() < normal.len());
        assert!(fast.len() >= 13_333);
    }

    #[test]
    fn converts_interleaved_integer_channels_to_mono() {
        let stereo = [i16::MAX, 0, i16::MIN, 0];
        let mono = samples_to_mono(&stereo, 2);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.5).abs() < 0.001);
        assert!((mono[1] + 0.5).abs() < 0.001);
    }

    #[test]
    fn trims_silence_and_rejects_constant_tones() {
        let mut samples = vec![0.0; 3_200];
        samples.extend((0..9_600).map(|index| {
            let envelope = 0.2 + 0.6 * (index % 4_000) as f32 / 4_000.0;
            (index as f32 * 0.09).sin() * envelope
        }));
        samples.extend(vec![0.0; 3_200]);
        let analysis = analyze_speech(&samples, TARGET_SAMPLE_RATE);
        // Trimming is intentionally window-granular (20 ms), so boundaries may retain a
        // partial silent window.
        assert!(analysis.start >= 3_200 && analysis.start < 3_520);
        assert!(analysis.end > 12_400 && analysis.end <= 12_960);
        assert!(analysis.meaningful_speech(3_200));

        let silence = analyze_speech(&vec![0.0; 16_000], TARGET_SAMPLE_RATE);
        assert!(!silence.meaningful_speech(1_600));
        let tone = analyze_speech(&vec![0.2; 16_000], TARGET_SAMPLE_RATE);
        assert!(!tone.meaningful_speech(1_600));
    }

    #[test]
    fn pcm16_wav_round_trip_is_mono_and_bounded() {
        let samples = [-1.0, -0.5, 0.0, 0.5, 1.0];
        let bytes = encode_pcm16_wav(&samples, TARGET_SAMPLE_RATE).unwrap();
        assert!(bytes.len() <= MAX_AUDIO_BYTES);
        let decoded = decode_wav_bytes(&bytes, TARGET_SAMPLE_RATE, 1).unwrap();
        assert_eq!(decoded.sample_rate, TARGET_SAMPLE_RATE);
        assert_eq!(decoded.samples.len(), samples.len());
        for (actual, expected) in decoded.samples.iter().zip(samples) {
            assert!((actual - expected).abs() <= 1.0 / 32_768.0);
        }
        assert!(decode_wav_bytes(&bytes, 8_000, 1).is_err());
        assert!(decode_wav_bytes(&bytes, TARGET_SAMPLE_RATE, 2).is_err());
    }

    #[test]
    fn integer_wav_depths_are_normalized_by_their_actual_width() {
        for bits in [8_u16, 16, 24, 32] {
            let scale = 1_u32 << (bits - 1);
            let minimum = if bits == 32 {
                i32::MIN
            } else {
                -(scale as i32)
            };
            let maximum = if bits == 32 {
                i32::MAX
            } else {
                scale as i32 - 1
            };
            let input = [minimum, minimum / 2, 0, maximum / 2, maximum];
            let mut cursor = Cursor::new(Vec::new());
            {
                let mut writer = hound::WavWriter::new(
                    &mut cursor,
                    hound::WavSpec {
                        channels: 1,
                        sample_rate: TARGET_SAMPLE_RATE,
                        bits_per_sample: bits,
                        sample_format: hound::SampleFormat::Int,
                    },
                )
                .unwrap();
                for sample in input {
                    writer.write_sample(sample).unwrap();
                }
                writer.finalize().unwrap();
            }
            let decoded = decode_wav_bytes(&cursor.into_inner(), TARGET_SAMPLE_RATE, 1).unwrap();
            assert_eq!(decoded.samples.len(), input.len());
            for (index, (actual, expected)) in decoded.samples.iter().zip(input).enumerate() {
                let expected = expected as f32 / scale as f32;
                assert!(
                    (actual - expected).abs() <= 1.0 / scale as f32,
                    "{bits}-bit sample {index}: {actual} != {expected}"
                );
            }
        }
    }

    #[test]
    fn output_renderer_replicates_mono_and_finishes_after_silent_callbacks() {
        let mut playback = PlaybackBuffer {
            samples: Zeroizing::new(vec![0.25, -0.5]),
            position: 0,
            drained: false,
            done: false,
        };
        let mut output = [0_i16; 6];
        render_output(&mut output, 2, &mut playback);
        assert_eq!(output, [8_192, 8_192, -16_384, -16_384, 0, 0]);
        assert_eq!(playback.position, 2);
        assert!(!playback.drained);

        render_output(&mut output[..2], 2, &mut playback);
        assert!(playback.drained);
        assert!(!playback.done);
        render_output(&mut output[..2], 2, &mut playback);
        assert!(playback.done);
    }

    #[test]
    fn validates_pcm_alignment_and_playback_rates() {
        assert!(decode_pcm16_bytes(&[0, 0, 0, 0], 2).is_ok());
        assert!(decode_pcm16_bytes(&[0, 0, 0], 2).is_err());
        assert!(validate_audio_metadata(MAX_AUDIO_BYTES + 1, 16_000, 1).is_err());
        assert!(validate_audio_metadata(4, 0, 1).is_err());
        assert!(validate_audio_metadata(4, 16_000, 0).is_err());
        for rate in [0.8, 1.0, 1.2] {
            assert!(validate_rate(rate).is_ok());
        }
        for rate in [0.0, 0.9, 1.1, f32::NAN, f32::INFINITY] {
            assert!(validate_rate(rate).is_err());
        }
    }
}
