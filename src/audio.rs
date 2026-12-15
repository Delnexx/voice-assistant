use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use sonora::config::{EchoCanceller, HighPassFilter, NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config as AecConfig, StreamConfig as AecStreamConfig};

use crate::config::Config;

const TARGET_RATE: u32 = 16_000;
pub const AEC_FRAME_SAMPLES: usize = 160;
const LOOPBACK_QUEUE_FRAMES: usize = 32;

pub struct Recording {
    pub raw: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
}

/// 10 ms framing wrapper around sonora's WebRTC AudioProcessing. AEC3, noise
/// suppression, and the high-pass filter operate at 16 kHz mono.
pub struct AecProcessor {
    apm: AudioProcessing,
}

impl AecProcessor {
    pub fn new() -> Result<Self> {
        Self::new_with(true, true)
    }

    /// Build the audio processor with independent echo cancellation and noise
    /// suppression toggles. The high-pass filter is always applied.
    pub fn new_with(echo_cancellation: bool, noise_suppression: bool) -> Result<Self> {
        let config = AecConfig {
            echo_canceller: echo_cancellation.then(EchoCanceller::default),
            noise_suppression: noise_suppression.then(|| NoiseSuppression {
                level: NoiseSuppressionLevel::High,
                ..Default::default()
            }),
            high_pass_filter: Some(HighPassFilter::default()),
            ..Default::default()
        };
        let apm = AudioProcessing::builder()
            .config(config)
            .capture_config(AecStreamConfig::new(TARGET_RATE, 1))
            .render_config(AecStreamConfig::new(TARGET_RATE, 1))
            .build();
        Ok(Self { apm })
    }

    /// Process the far-end (speaker/loopback) frame so AEC3 can estimate echo.
    pub fn analyze_render_f32(&mut self, frame: &[f32; AEC_FRAME_SAMPLES]) {
        let src = [frame.as_slice()];
        let mut output = [0.0f32; AEC_FRAME_SAMPLES];
        let mut dest = [output.as_mut_slice()];
        let _ = self.apm.process_render_f32(&src, &mut dest);
    }

    /// Process one 10 ms microphone frame in place. Returns false on a
    /// processing error so callers can fall back to the raw frame.
    pub fn process_capture_f32(&mut self, frame: &mut [f32; AEC_FRAME_SAMPLES]) -> bool {
        let src = [frame.as_slice()];
        let mut output = [0.0f32; AEC_FRAME_SAMPLES];
        let mut dest = [output.as_mut_slice()];
        match self.apm.process_capture_f32(&src, &mut dest) {
            Ok(()) => {
                frame.copy_from_slice(&output);
                true
            }
            Err(_) => false,
        }
    }
}

pub type LoopbackFrames = Arc<Mutex<VecDeque<[f32; AEC_FRAME_SAMPLES]>>>;

/// Bumped after SoundVolumeView changes the default render device. Both the
/// wake listener and the TTS output thread observe it and rebuild their device
/// handles without restarting the process.
static OUTPUT_ROUTE_EPOCH: AtomicU64 = AtomicU64::new(0);
static INPUT_LEVEL_BITS: AtomicU32 = AtomicU32::new(0);
static OUTPUT_LEVEL_BITS: AtomicU32 = AtomicU32::new(0);

fn clamp_level(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Lock-free normalized microphone level used by the desktop telemetry ticker.
pub fn set_input_level(level: f32) {
    INPUT_LEVEL_BITS.store(clamp_level(level).to_bits(), Ordering::Relaxed);
}

pub fn input_level() -> f32 {
    f32::from_bits(INPUT_LEVEL_BITS.load(Ordering::Relaxed))
}

/// Lock-free normalized TTS playback envelope used by the desktop telemetry
/// ticker. Audio callbacks must never allocate or take a lock for this path.
pub fn set_output_level(level: f32) {
    OUTPUT_LEVEL_BITS.store(clamp_level(level).to_bits(), Ordering::Relaxed);
}

pub fn output_level() -> f32 {
    f32::from_bits(OUTPUT_LEVEL_BITS.load(Ordering::Relaxed))
}

pub fn reset_audio_levels() {
    INPUT_LEVEL_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
    OUTPUT_LEVEL_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
}

pub fn mark_output_route_changed() {
    OUTPUT_ROUTE_EPOCH.fetch_add(1, Ordering::SeqCst);
}

pub fn output_route_epoch() -> u64 {
    OUTPUT_ROUTE_EPOCH.load(Ordering::SeqCst)
}

fn mark_loopback_started(healthy: &AtomicBool) {
    healthy.store(true, Ordering::SeqCst);
}

fn mark_loopback_error(healthy: &AtomicBool, needs_rebuild: &AtomicBool) {
    healthy.store(false, Ordering::SeqCst);
    needs_rebuild.store(true, Ordering::SeqCst);
}

pub struct LoopbackCapture {
    pub stream: cpal::Stream,
    pub frames: LoopbackFrames,
    pub healthy: Arc<AtomicBool>,
    pub needs_rebuild: Arc<AtomicBool>,
}

/// WASAPI loopback capture on the default render device. cpal transparently
/// enables loopback mode when an output device is used as an input. The
/// callback downmixes and resamples to 16 kHz and fills a small bounded queue;
/// the oldest frame is dropped on overflow so the audio callback never blocks.
#[cfg(windows)]
pub fn open_loopback_capture() -> Result<LoopbackCapture> {
    open_loopback_capture_with_health(Arc::new(AtomicBool::new(true)))
}

#[cfg(windows)]
pub fn open_loopback_capture_with_health(healthy: Arc<AtomicBool>) -> Result<LoopbackCapture> {
    healthy.store(false, Ordering::SeqCst);
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("no default output device for loopback")?;
    let supported = device.default_output_config()?;
    let sample_format = supported.sample_format();
    let default_config: cpal::StreamConfig = supported.into();
    let rate = default_config.sample_rate;
    let channels = default_config.channels as usize;
    let frames: LoopbackFrames =
        Arc::new(Mutex::new(VecDeque::with_capacity(LOOPBACK_QUEUE_FRAMES)));
    let needs_rebuild = Arc::new(AtomicBool::new(false));

    let err_fn = {
        let healthy = healthy.clone();
        let needs_rebuild = needs_rebuild.clone();
        move |err: cpal::Error| {
            let text = err.to_string();
            if !text.contains("buffer underrun or overrun") {
                mark_loopback_error(&healthy, &needs_rebuild);
                eprintln!("loopback audio error: {text}");
            }
        }
    };

    let build = |config: cpal::StreamConfig| -> Result<cpal::Stream> {
        let sink = frames.clone();
        let mut resampler = Resampler::new(rate);
        let mut pending = Vec::new();
        match sample_format {
            SampleFormat::F32 => Ok(device.build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    push_loopback(
                        data.iter().copied(),
                        channels,
                        &mut resampler,
                        &mut pending,
                        &sink,
                    );
                },
                err_fn,
                None,
            )?),
            SampleFormat::I16 => Ok(device.build_input_stream(
                config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    push_loopback(
                        data.iter().map(|&value| value as f32 / 32768.0),
                        channels,
                        &mut resampler,
                        &mut pending,
                        &sink,
                    );
                },
                err_fn,
                None,
            )?),
            SampleFormat::U16 => Ok(device.build_input_stream(
                config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    push_loopback(
                        data.iter().map(|&value| (value as f32 - 32768.0) / 32768.0),
                        channels,
                        &mut resampler,
                        &mut pending,
                        &sink,
                    );
                },
                err_fn,
                None,
            )?),
            other => bail!("unsupported loopback sample format: {other:?}"),
        }
    };

    let stream = build(default_config)?;
    stream.play()?;
    mark_loopback_started(&healthy);
    Ok(LoopbackCapture {
        stream,
        frames,
        healthy,
        needs_rebuild,
    })
}

#[cfg(not(windows))]
pub fn open_loopback_capture() -> Result<LoopbackCapture> {
    bail!("WASAPI loopback is Windows-only")
}

#[cfg(not(windows))]
pub fn open_loopback_capture_with_health(_healthy: Arc<AtomicBool>) -> Result<LoopbackCapture> {
    bail!("WASAPI loopback is Windows-only")
}

fn push_loopback(
    samples: impl Iterator<Item = f32>,
    channels: usize,
    resampler: &mut Resampler,
    pending: &mut Vec<f32>,
    frames: &LoopbackFrames,
) {
    let channels = channels.max(1);
    let mut mono = Vec::new();
    let mut sum = 0.0f32;
    let mut count = 0usize;
    for sample in samples {
        sum += sample;
        count += 1;
        if count == channels {
            mono.push(sum / channels as f32);
            sum = 0.0;
            count = 0;
        }
    }
    if count > 0 {
        mono.push(sum / count as f32);
    }
    if mono.is_empty() {
        return;
    }
    resampler.push(&mono, pending);
    while pending.len() >= AEC_FRAME_SAMPLES {
        let mut frame = [0.0f32; AEC_FRAME_SAMPLES];
        frame.copy_from_slice(&pending[..AEC_FRAME_SAMPLES]);
        pending.drain(..AEC_FRAME_SAMPLES);
        if let Ok(mut queue) = frames.try_lock() {
            if queue.len() >= LOOPBACK_QUEUE_FRAMES {
                queue.pop_front();
            }
            queue.push_back(frame);
        }
    }
}

pub struct Stats {
    pub peak: f32,
    pub rms: f32,
    pub secs: f32,
    pub gain: f32,
}

impl Stats {
    fn of(samples: &[f32]) -> Self {
        let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
        Stats {
            peak,
            rms,
            secs: samples.len() as f32 / TARGET_RATE as f32,
            gain: 1.0,
        }
    }
}

/// Record until Enter (or Q/Esc to cancel).
pub fn capture_until_enter(cfg: &Config) -> Result<Recording> {
    let device = pick_device(cfg)?;
    capture_device(&device, || {
        // Give the starting Enter (and its auto-repeat) time to be released,
        // then throw away every stale key event. Without this the same Enter
        // can land in wait_enter() below and stop the recording instantly.
        std::thread::sleep(Duration::from_millis(250));
        drain_key_events();
        if wait_enter()? {
            Ok(())
        } else {
            bail!("cancelled")
        }
    })
}

/// Name of the microphone that will be used.
pub fn input_name(cfg: &Config) -> String {
    pick_device(cfg)
        .map(|d| d.to_string())
        .unwrap_or_else(|_| "default".to_string())
}

pub fn default_output_name() -> String {
    cpal::default_host()
        .default_output_device()
        .map(|device| device.to_string())
        .unwrap_or_default()
}

/// True when the selected microphone is actually a render/loopback endpoint
/// paired with the current output. In that wiring JARVIS hears its own TTS
/// digitally, so live barge-in must stay in classic fallback.
pub fn is_loopback_route(input_name: &str, output_name: &str) -> bool {
    let input = input_name.to_lowercase();
    let output = output_name.to_lowercase();
    if input.contains("stereo mix")
        || input.contains("what u hear")
        || input.contains("wave out mix")
        || input.contains("loopback")
    {
        return true;
    }
    let virtual_pair = input.contains("vb-audio")
        && output.contains("vb-audio")
        && input.contains("cable output")
        && output.contains("cable input");
    virtual_pair || (input.contains("cable output") && output.contains("cable input"))
}

pub(crate) fn pick_device(cfg: &Config) -> Result<cpal::Device> {
    let host = cpal::default_host();

    if let Some(wanted) = &cfg.input_device {
        if let Ok(devices) = host.input_devices() {
            let needle = wanted.to_lowercase();
            for device in devices {
                if device.to_string().to_lowercase().contains(&needle) {
                    return Ok(device);
                }
            }
        }
        eprintln!("warning: input device «{wanted}» not found, using system default");
    }

    host.default_input_device()
        .context("no input device (microphone)")
}

fn capture_device(
    device: &cpal::Device,
    control: impl FnOnce() -> Result<()>,
) -> Result<Recording> {
    let supported = device.default_input_config()?;
    let sample_format = supported.sample_format();
    let supported_buffer = *supported.buffer_size();
    let default_config: cpal::StreamConfig = supported.into();
    let rate = default_config.sample_rate;
    let channels = default_config.channels as usize;

    // A fresh WASAPI stream on a USB mic often starts with a tiny default
    // buffer and reports "buffer underrun or overrun" right away. A slightly
    // larger fixed buffer (clamped to what the device supports) avoids it.
    let mut stream_config = default_config;
    if let cpal::SupportedBufferSize::Range { min, max } = supported_buffer {
        let frames = 2048u32.clamp(min, max);
        stream_config.buffer_size = cpal::BufferSize::Fixed(frames);
    }

    let samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::with_capacity(
        rate as usize * channels * 30,
    )));
    let sink = samples.clone();

    let err_fn = |err: cpal::Error| {
        // The USB/WASAPI driver reports this once at every stream start;
        // audio is still captured fine, so do not print it as a scary error.
        let text = err.to_string();
        if !text.contains("buffer underrun or overrun") {
            eprintln!("audio input error: {text}");
        }
    };

    let build = |config: cpal::StreamConfig| -> Result<cpal::Stream> {
        let sink = sink.clone();
        match sample_format {
            SampleFormat::F32 => Ok(device.build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    if let Ok(mut buf) = sink.try_lock() {
                        buf.extend_from_slice(data);
                    }
                },
                err_fn,
                None,
            )?),
            SampleFormat::I16 => Ok(device.build_input_stream(
                config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    if let Ok(mut buf) = sink.try_lock() {
                        buf.extend(data.iter().map(|&v| v as f32 / 32768.0));
                    }
                },
                err_fn,
                None,
            )?),
            SampleFormat::U16 => Ok(device.build_input_stream(
                config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    if let Ok(mut buf) = sink.try_lock() {
                        buf.extend(data.iter().map(|&v| (v as f32 - 32768.0) / 32768.0));
                    }
                },
                err_fn,
                None,
            )?),
            other => bail!("unsupported sample format: {other:?}"),
        }
    };

    let stream = match build(stream_config) {
        Ok(stream) => stream,
        Err(err) => {
            eprintln!("audio: fixed buffer rejected ({err}), retrying with the default size");
            build(default_config)?
        }
    };

    stream.play()?;
    control()?;
    drop(stream);

    let raw = std::mem::take(&mut *samples.lock().unwrap());
    if raw.is_empty() {
        bail!("no audio captured (microphone produced no samples)");
    }

    Ok(Recording {
        raw,
        rate,
        channels,
    })
}

/// Record from the default microphone until Enter, write a 16 kHz WAV.
pub fn record_to_wav(cfg: &Config, path: &Path) -> Result<Stats> {
    let rec = capture_until_enter(cfg)?;
    let mut mono = resample_mono(&rec.raw, rec.rate, rec.channels);

    // The start/stop Enter produces a mechanical click at the very beginning
    // and end of the clip. Cut it so it is never mistaken for speech.
    let pad_head = (TARGET_RATE as usize * 150) / 1000;
    let pad_tail = (TARGET_RATE as usize * 100) / 1000;
    if mono.len() > pad_head + pad_tail + TARGET_RATE as usize / 4 {
        mono = mono[pad_head..mono.len() - pad_tail].to_vec();
    }

    let mut stats = Stats::of(&mono);
    apply_gain(&mut mono, &mut stats);
    write_wav(path, &mono)?;
    Ok(stats)
}

fn apply_gain(mono: &mut [f32], stats: &mut Stats) {
    // Never amplify silence: ASR hears boosted noise as quiet speech and
    // hallucinates whole sentences ("Good luck. Good luck."). Lift only audio
    // that already looks like real speech.
    const MIN_SPEECH_RMS: f32 = 0.003;
    const TARGET_RMS: f32 = 0.06;
    const MAX_GAIN: f32 = 6.0;

    if stats.rms < MIN_SPEECH_RMS || stats.rms >= TARGET_RMS {
        return;
    }

    let mut gain = (TARGET_RMS / stats.rms).min(MAX_GAIN);
    if stats.peak > 0.0 {
        gain = gain.min(0.95 / stats.peak);
    }
    if gain <= 1.3 {
        return;
    }

    for sample in mono {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
    stats.gain = gain;
}

/// Record a fixed duration, print levels, write a WAV. For debugging.
pub fn record_diagnostic(cfg: &Config, duration: Duration, path: &Path) -> Result<()> {
    let device = pick_device(cfg)?;
    println!("mic: {device}");
    let rec = capture_device(&device, || {
        std::thread::sleep(duration);
        Ok(())
    })?;

    let mono = resample_mono(&rec.raw, rec.rate, rec.channels);
    let peak = mono.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    let rms = (mono.iter().map(|s| s * s).sum::<f32>() / mono.len().max(1) as f32).sqrt();

    println!(
        "captured: {:.2} s, {} Hz, {} ch, peak {:.3}, rms {:.4}",
        mono.len() as f32 / TARGET_RATE as f32,
        rec.rate,
        rec.channels,
        peak,
        rms
    );

    let mut mono = mono;
    let mut stats = Stats {
        peak,
        rms,
        secs: mono.len() as f32 / TARGET_RATE as f32,
        gain: 1.0,
    };
    apply_gain(&mut mono, &mut stats);
    if stats.gain > 1.5 {
        println!("gain: x{:.0}", stats.gain);
    }

    write_wav(path, &mono)
}

/// Second-order Butterworth low-pass biquad (Direct Form II transposed).
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn low_pass(sample_rate: f32, cutoff: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * cutoff / sample_rate;
        let cos = w0.cos();
        let alpha = w0.sin() / std::f32::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Biquad {
            b0: (1.0 - cos) * 0.5 / a0,
            b1: (1.0 - cos) / a0,
            b2: (1.0 - cos) * 0.5 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, sample: f32) -> f32 {
        let out = self.b0 * sample + self.z1;
        self.z1 = self.b1 * sample - self.a1 * out + self.z2;
        self.z2 = self.b2 * sample - self.a2 * out;
        out
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Streaming resampler to 16 kHz with an anti-aliasing low-pass before
/// decimation. Used by both the wake listener and the one-shot WAV path.
pub struct Resampler {
    step: f64,
    pos: f64,
    buffer: Vec<f32>,
    filter: Option<Biquad>,
}

impl Resampler {
    pub fn new(input_rate: u32) -> Self {
        let step = if input_rate == 0 {
            1.0
        } else {
            input_rate as f64 / TARGET_RATE as f64
        };
        // 7.2 kHz leaves a guard band below the 8 kHz Nyquist limit of the
        // 16 kHz output. The filter is only useful when decimating.
        let filter = (input_rate as f64 > TARGET_RATE as f64 * 1.1)
            .then(|| Biquad::low_pass(input_rate as f32, 7_200.0));
        Resampler {
            step,
            pos: 0.0,
            buffer: Vec::new(),
            filter,
        }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if let Some(filter) = &mut self.filter {
            self.buffer
                .extend(input.iter().map(|&sample| filter.process(sample)));
        } else {
            self.buffer.extend_from_slice(input);
        }

        while self.pos + 1.0 < self.buffer.len() as f64 {
            let index = self.pos.floor() as usize;
            let fraction = (self.pos - index as f64) as f32;
            let a = self.buffer[index];
            let b = self.buffer[index + 1];
            out.push(a + (b - a) * fraction);
            self.pos += self.step;
        }

        let consumed = self.pos.floor() as usize;
        if consumed > 0 {
            let consumed = consumed.min(self.buffer.len());
            self.buffer.drain(..consumed);
            self.pos -= consumed as f64;
        }
    }

    pub fn reset(&mut self) {
        self.buffer.clear();
        self.pos = 0.0;
        if let Some(filter) = &mut self.filter {
            filter.reset();
        }
    }
}

/// Downmix to mono and resample to 16 kHz with anti-aliasing.
pub fn resample_mono(samples: &[f32], rate: u32, channels: usize) -> Vec<f32> {
    let frames = samples.len() / channels.max(1);
    let mut mono = Vec::with_capacity(frames);
    for frame in 0..frames {
        let base = frame * channels;
        let sum: f32 = samples[base..base + channels].iter().sum();
        mono.push(sum / channels as f32);
    }

    if rate == TARGET_RATE || rate == 0 {
        return mono;
    }

    let expected = (mono.len() as u64 * TARGET_RATE as u64 / rate as u64) as usize;
    let mut out = Vec::with_capacity(expected);
    let mut resampler = Resampler::new(rate);
    resampler.push(&mono, &mut out);
    out.truncate(expected);
    out
}

/// Read a PCM/float WAV into interleaved f32 samples at its native rate.
/// Used by the offline wake-word test, which must not touch the microphone.
pub fn read_wav(path: &Path) -> Result<Recording> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("не удалось открыть WAV {}", path.display()))?;
    let spec = reader.spec();

    let raw = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<std::result::Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => match spec.bits_per_sample {
            16 => reader
                .samples::<i16>()
                .map(|sample| sample.map(|value| value as f32 / 32768.0))
                .collect::<std::result::Result<Vec<_>, _>>()?,
            24 => reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 / 8_388_608.0))
                .collect::<std::result::Result<Vec<_>, _>>()?,
            32 => reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 / 2_147_483_648.0))
                .collect::<std::result::Result<Vec<_>, _>>()?,
            bits => bail!("неподдерживаемая разрядность WAV: {bits} бит"),
        },
    };

    if raw.is_empty() {
        bail!("WAV пустой: {}", path.display());
    }

    Ok(Recording {
        raw,
        rate: spec.sample_rate,
        channels: spec.channels as usize,
    })
}

pub fn write_wav(path: &Path, samples_16k: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: TARGET_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in samples_16k {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        writer.write_sample(v)?;
    }
    writer.finalize()?;
    Ok(())
}

/// Names of all capture devices currently exposed by the default host.
pub fn list_input_devices() -> Result<Vec<String>> {
    let host = cpal::default_host();
    let mut names = Vec::new();
    for device in host.input_devices()? {
        let name = device.to_string();
        if !name.trim().is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

/// Record one second from every input device and report signal levels.
pub fn scan_inputs(seconds: f32) -> Result<()> {
    let host = cpal::default_host();
    let devices: Vec<cpal::Device> = host.input_devices()?.collect();
    println!("input devices: {}\n", devices.len());

    for (i, device) in devices.iter().enumerate() {
        let name = device.to_string();
        let result = capture_device(device, || {
            std::thread::sleep(Duration::from_secs_f32(seconds));
            Ok(())
        });

        match result {
            Ok(rec) => {
                let mono = resample_mono(&rec.raw, rec.rate, rec.channels);
                let peak = mono.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
                let rms =
                    (mono.iter().map(|s| s * s).sum::<f32>() / mono.len().max(1) as f32).sqrt();
                let mark = if peak > 0.01 { "   <-- signal" } else { "" };
                println!("[{i:2}] {name:<50} peak {peak:.3}  rms {rms:.4}{mark}");
            }
            Err(err) => println!("[{i:2}] {name:<50} error: {err}"),
        }
    }
    Ok(())
}

/// Live level meter: shows microphone signal while you speak or press mute.
pub fn monitor(cfg: &Config, seconds: f32) -> Result<()> {
    let device = pick_device(cfg)?;
    println!("mic: {device}  (говори или жми mute — уровень должен меняться)");

    let supported = device.default_input_config()?;
    let sample_format = supported.sample_format();
    let stream_config: cpal::StreamConfig = supported.into();
    let rate = stream_config.sample_rate;
    let channels = stream_config.channels as usize;

    let samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::with_capacity(
        rate as usize * channels * 30,
    )));
    let sink = samples.clone();
    let err_fn = |err: cpal::Error| {
        // The USB/WASAPI driver reports this once at every stream start;
        // audio is still captured fine, so do not print it as a scary error.
        let text = err.to_string();
        if !text.contains("buffer underrun or overrun") {
            eprintln!("audio input error: {text}");
        }
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            stream_config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                if let Ok(mut buf) = sink.try_lock() {
                    buf.extend_from_slice(data);
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => device.build_input_stream(
            stream_config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                if let Ok(mut buf) = sink.try_lock() {
                    buf.extend(data.iter().map(|&v| v as f32 / 32768.0));
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::U16 => device.build_input_stream(
            stream_config,
            move |data: &[u16], _: &cpal::InputCallbackInfo| {
                if let Ok(mut buf) = sink.try_lock() {
                    buf.extend(data.iter().map(|&v| (v as f32 - 32768.0) / 32768.0));
                }
            },
            err_fn,
            None,
        )?,
        other => bail!("unsupported sample format: {other:?}"),
    };

    stream.play()?;
    let start = std::time::Instant::now();
    let mut shown = 0usize;

    while start.elapsed().as_secs_f32() < seconds {
        std::thread::sleep(Duration::from_millis(100));
        let buf = samples.lock().unwrap();
        let fresh = &buf[shown..];
        shown = buf.len();
        if fresh.is_empty() {
            continue;
        }
        let peak = fresh.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
        let rms = (fresh.iter().map(|s| s * s).sum::<f32>() / fresh.len() as f32).sqrt();
        let bars = ((rms * 400.0) as usize).min(40);
        println!(
            "{:>5.1}s  peak {:.3}  rms {:.4}  {}",
            start.elapsed().as_secs_f32(),
            peak,
            rms,
            "#".repeat(bars)
        );
    }
    drop(stream);
    Ok(())
}

/// Throw away every pending console key event.
///
/// Windows keeps queued key presses (including auto-repeat) in the console
/// input buffer. A leftover Enter from the previous step would otherwise
/// instantly stop the recording that just started.
pub fn drain_key_events() {
    while let Ok(true) = event::poll(Duration::ZERO) {
        let _ = event::read();
    }
}

/// Block until Enter (true) or Q/Esc (false).
pub fn wait_enter() -> Result<bool> {
    drain_key_events();

    loop {
        if let Event::Key(key) = event::read()? {
            if key.kind == KeyEventKind::Press {
                match key.code {
                    KeyCode::Enter => return Ok(true),
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => return Ok(false),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AEC_FRAME_SAMPLES, AecProcessor, Resampler, mark_loopback_error, mark_loopback_started,
        resample_mono,
    };
    use std::f32::consts::PI;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn audio_level_atomics_clamp_reset_and_stay_bounded() {
        super::set_input_level(-1.0);
        assert_eq!(super::input_level(), 0.0);
        super::set_input_level(2.0);
        assert_eq!(super::input_level(), 1.0);
        super::set_output_level(0.5);
        assert!((super::output_level() - 0.5).abs() < f32::EPSILON);
        super::set_output_level(f32::NAN);
        assert_eq!(super::output_level(), 0.0);
        super::reset_audio_levels();
        assert_eq!(super::input_level(), 0.0);
        assert_eq!(super::output_level(), 0.0);
    }

    const RATE_48K: u32 = 48_000;
    const TARGET: u32 = 16_000;

    fn sine(freq: f32, rate: u32, samples: usize, amplitude: f32) -> Vec<f32> {
        (0..samples)
            .map(|i| (2.0 * PI * freq * i as f32 / rate as f32).sin() * amplitude)
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn detects_virtual_loopback_routes() {
        assert!(super::is_loopback_route(
            "CABLE Output (VB-Audio Virtual Cable)",
            "CABLE Input (VB-Audio Virtual Cable)"
        ));
        assert!(super::is_loopback_route("Stereo Mix (Realtek)", "Speakers"));
        assert!(!super::is_loopback_route(
            "Microphone (USB Microphone)",
            "Speakers (USB Audio Device)"
        ));
    }

    #[test]
    fn loopback_health_starts_red_and_tracks_playback_errors() {
        let healthy = AtomicBool::new(false);
        let needs_rebuild = AtomicBool::new(false);
        assert!(!healthy.load(Ordering::SeqCst));

        mark_loopback_started(&healthy);
        assert!(healthy.load(Ordering::SeqCst));

        mark_loopback_error(&healthy, &needs_rebuild);
        assert!(!healthy.load(Ordering::SeqCst));
        assert!(needs_rebuild.load(Ordering::SeqCst));
    }

    #[test]
    fn aec_processor_processes_10ms_frames() {
        assert_eq!(AEC_FRAME_SAMPLES, 160);
        let mut aec = AecProcessor::new().unwrap();
        for index in 0..20 {
            let mut capture = [0.0f32; AEC_FRAME_SAMPLES];
            let render = [0.02f32; AEC_FRAME_SAMPLES];
            for (offset, sample) in capture.iter_mut().enumerate() {
                *sample = ((index * AEC_FRAME_SAMPLES + offset) as f32 * 0.01).sin() * 0.1;
            }
            aec.analyze_render_f32(&render);
            assert!(aec.process_capture_f32(&mut capture));
            assert!(capture.iter().all(|sample| sample.is_finite()));
        }
    }

    #[test]
    fn resampler_output_length_matches_target_rate() {
        let input = vec![0.0f32; RATE_48K as usize];
        let mut out = Vec::new();
        let mut resampler = Resampler::new(RATE_48K);
        resampler.push(&input, &mut out);
        assert_eq!(out.len(), TARGET as usize);

        let mut chunked = Vec::new();
        let mut resampler = Resampler::new(RATE_48K);
        for chunk in input.chunks(480) {
            resampler.push(chunk, &mut chunked);
        }
        assert_eq!(chunked.len(), TARGET as usize);
    }

    #[test]
    fn resampler_preserves_silence_and_dc() {
        let mut resampler = Resampler::new(RATE_48K);
        let mut silence = Vec::new();
        resampler.push(&vec![0.0f32; RATE_48K as usize], &mut silence);
        assert!(silence.iter().all(|sample| *sample == 0.0));

        let mut dc = Vec::new();
        resampler.push(&vec![0.5f32; RATE_48K as usize], &mut dc);
        let settled = &dc[100..];
        assert!(
            settled.iter().all(|sample| (sample - 0.5).abs() < 0.01),
            "DC should pass through the low-pass, got {:?}",
            &settled[..settled.len().min(4)]
        );
    }

    #[test]
    fn resampler_attenuates_high_frequencies_before_downsampling() {
        let input = sine(12_000.0, RATE_48K, RATE_48K as usize, 0.8);
        let input_rms = rms(&input);

        let mut out = Vec::new();
        let mut resampler = Resampler::new(RATE_48K);
        resampler.push(&input, &mut out);

        // Skip the filter's start-up transient (0.1 s at 16 kHz).
        let settled = &out[1_600..];
        let output_rms = rms(settled);
        assert!(
            output_rms < input_rms * 0.5,
            "12 kHz should be attenuated: in {input_rms:.3}, out {output_rms:.3}"
        );
    }

    #[test]
    fn resampler_reset_clears_filter_and_buffer_state() {
        let mut resampler = Resampler::new(RATE_48K);
        let mut warmup = Vec::new();
        resampler.push(&vec![0.5f32; RATE_48K as usize / 10], &mut warmup);
        warmup.clear();

        resampler.reset();
        resampler.push(&vec![0.0f32; RATE_48K as usize / 10], &mut warmup);
        assert!(warmup.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn resample_mono_handles_passthrough_and_downsampling() {
        assert_eq!(resample_mono(&[0.2, -0.2], TARGET, 1), vec![0.2, -0.2]);

        let stereo = vec![0.25f32; RATE_48K as usize * 2];
        let mono = resample_mono(&stereo, RATE_48K, 2);
        assert_eq!(mono.len(), TARGET as usize);
        assert!(
            mono[100..]
                .iter()
                .all(|sample| (sample - 0.25).abs() < 0.01)
        );
    }
}
