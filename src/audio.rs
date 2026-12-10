use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};

use crate::config::Config;

const TARGET_RATE: u32 = 16_000;

pub struct Recording {
    pub raw: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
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

/// Downmix to mono and linearly resample to 16 kHz.
pub fn resample_mono(samples: &[f32], rate: u32, channels: usize) -> Vec<f32> {
    let frames = samples.len() / channels.max(1);
    let mut mono = Vec::with_capacity(frames);
    for frame in 0..frames {
        let base = frame * channels;
        let sum: f32 = samples[base..base + channels].iter().sum();
        mono.push(sum / channels as f32);
    }

    if rate == TARGET_RATE {
        return mono;
    }

    let out_len = (mono.len() as u64 * TARGET_RATE as u64 / rate as u64) as usize;
    let step = rate as f64 / TARGET_RATE as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * step;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = mono.get(idx).copied().unwrap_or(0.0);
        let b = mono.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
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
