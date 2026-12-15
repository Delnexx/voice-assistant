//! Always-on wake-word listener.
//!
//! The microphone stream is opened once and kept alive in a dedicated thread.
//! A lightweight WebRTC VAD cuts speech into utterances; every closed utterance
//! is transcribed by GigaAM-v4 (Qwen3-ASR fallback). There is no
//! streaming/partial recognition: the model only sees the complete segment
//! after the pause. If the configured wake
//! phrase is present, the command is sent to the dialog loop. No Enter key is
//! involved.
//!
//! The wake phrase is deliberately arbitrary: it is compared against the
//! transcript rather than baked into an acoustic model. Cyrillic and Latin
//! spellings are transliterated to the same form, so `Джарвис` and `Jarvis`
//! both match the same configured word.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, StreamTrait};
use webrtc_vad::{SampleRate, Vad, VadMode};

use crate::audio;
use crate::config::{self, BargeMode, Config};
use crate::logs;
use crate::stt;

const TARGET_RATE: u32 = 16_000;
const FRAME_MS: u64 = 20;
const FRAME_SAMPLES: usize = (TARGET_RATE as usize * FRAME_MS as usize) / 1000;
const PREROLL_MS: u64 = 300;
const START_SPEECH_FRAMES: usize = 3;
const MIN_SPEECH_MS: u64 = 200;
/// Safety cap used when `WAKE_MAX_SEGMENT_SECS=0` so a stuck VAD cannot grow
/// one segment until memory is exhausted.
const UNBOUNDED_SEGMENT_CAP_SECS: u64 = 180;
/// AEC frames are normalized to this RMS for the desktop input meter.
const INPUT_LEVEL_RMS_REFERENCE: f32 = 0.12;
/// RMS below this is microphone noise floor, not useful level telemetry.
const INPUT_LEVEL_NOISE_FLOOR_RMS: f32 = 0.004;
/// Ignore microphone input briefly after a spoken reply so the room's echo tail
/// of the last TTS word does not become a ghost follow-up command.
const ECHO_TAIL_MS: u64 = 180;

fn normalize_input_level(frame_rms: f32) -> f32 {
    if !frame_rms.is_finite() || frame_rms < INPUT_LEVEL_NOISE_FLOOR_RMS {
        0.0
    } else {
        (frame_rms / INPUT_LEVEL_RMS_REFERENCE).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct WakeMetrics {
    pub vad_speech_ms: u64,
    pub vad_tail_ms: u64,
    pub stt_engine: String,
    pub stt_ms: u64,
    pub aliases_ms: u64,
}

#[derive(Debug, Clone)]
pub enum WakeEvent {
    /// Only the wake word was heard; the main loop should prompt and arm the
    /// listener for the following command.
    Wake,
    /// Wake word plus a command, or a command after a wake-only event.
    Command(String),
    /// No command arrived during the command window.
    Timeout,
    /// Post-AEC speech was detected while JARVIS was speaking. This is an
    /// early notification; the full `Command` follows after the pause.
    BargeSpeechStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Idle,
    Command,
}

struct Control {
    enabled: bool,
    mode: Mode,
    stop: bool,
    epoch: u64,
    command_deadline: Option<Instant>,
    command_timeout: Duration,
    debug: bool,
    barge: bool,
    voice_barge_mode: BargeMode,
    barge_warmup: Duration,
    barge_ready_at: Option<Instant>,
    ignore_until: Option<Instant>,
}

impl Control {
    fn new(command_timeout: Duration, debug: bool) -> Self {
        Control {
            enabled: true,
            mode: Mode::Idle,
            stop: false,
            epoch: 0,
            command_deadline: None,
            command_timeout,
            debug,
            barge: false,
            voice_barge_mode: BargeMode::Classic,
            barge_warmup: Duration::from_millis(300),
            barge_ready_at: None,
            ignore_until: None,
        }
    }
}

/// Handle to the background listener. Dropping it stops the thread.
pub struct WakeHandle {
    rx: Receiver<WakeEvent>,
    barge_rx: Arc<Mutex<Receiver<WakeEvent>>>,
    last_metrics: Arc<Mutex<Option<WakeMetrics>>>,
    control: Arc<Mutex<Control>>,
    loopback_healthy: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Cloneable receiver for the barge-in watcher. It sees wake/command events
/// while JARVIS is speaking, independently of the main dialog receiver.
#[derive(Clone)]
pub struct BargeHandle {
    rx: Arc<Mutex<Receiver<WakeEvent>>>,
    last_metrics: Arc<Mutex<Option<WakeMetrics>>>,
}

impl BargeHandle {
    pub fn recv_timeout(&self, timeout: Duration) -> Option<WakeEvent> {
        self.rx
            .lock()
            .ok()
            .and_then(|rx| rx.recv_timeout(timeout).ok())
    }

    pub fn take_last_metrics(&self) -> Option<WakeMetrics> {
        self.last_metrics
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }
}

impl WakeHandle {
    pub fn start(cfg: &Config) -> Result<Self> {
        if cfg.wake_words.is_empty() {
            bail!("WAKE_WORDS пуст: нечего слушать");
        }

        let (event_tx, event_rx) = mpsc::channel();
        let (barge_tx, barge_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let last_metrics = Arc::new(Mutex::new(None));
        let control = Arc::new(Mutex::new({
            let mut control = Control::new(
                Duration::from_secs(cfg.wake_timeout_secs),
                cfg.debug || cfg.wake_debug,
            );
            control.voice_barge_mode = cfg.voice_barge_mode;
            control.barge_warmup = Duration::from_millis(cfg.barge_warmup_ms);
            control
        }));
        let loopback_healthy = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));

        let cfg_thread = cfg.clone();
        let control_thread = control.clone();
        let alive_thread = alive.clone();
        let metrics_thread = last_metrics.clone();
        let listener_control = ListenerControl {
            control: control_thread,
            loopback_healthy: loopback_healthy.clone(),
        };
        let thread = thread::Builder::new()
            .name("jarvis-wake".to_string())
            .spawn(move || {
                let result = run_listener(
                    cfg_thread,
                    event_tx,
                    barge_tx,
                    metrics_thread,
                    listener_control,
                    alive_thread.clone(),
                    ready_tx,
                );
                if let Err(err) = result {
                    eprintln!("wake: {err}");
                }
                alive_thread.store(false, Ordering::SeqCst);
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(())) => Ok(WakeHandle {
                rx: event_rx,
                barge_rx: Arc::new(Mutex::new(barge_rx)),
                last_metrics,
                control,
                loopback_healthy,
                alive,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                bail!("{err}");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                bail!("wake: поток запуска завершился без ответа");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(mut control) = control.lock() {
                    control.stop = true;
                }
                // Do not block shutdown if the model is still loading; the
                // thread will observe `stop` and clean up by itself.
                drop(thread);
                bail!("wake: таймаут запуска (30 с)");
            }
        }
    }

    pub fn try_recv(&self) -> Option<WakeEvent> {
        self.rx.try_recv().ok()
    }

    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> std::result::Result<WakeEvent, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    /// Stop reacting to microphone audio, but keep the stream and model alive.
    pub fn pause(&self) {
        self.update(|control| {
            control.enabled = false;
            control.command_deadline = None;
            control.epoch += 1;
            control.ignore_until = None;
            if control.debug {
                eprintln!("[{}] [wake] paused", config::log_timestamp());
            }
        });
        self.drain();
        self.drain_barge();
    }

    /// Return to idle listening and discard anything captured while paused.
    pub fn resume(&self) {
        // Bump the epoch first so queued/in-flight segments become stale, then
        // drain events produced before the switch. Draining first could throw
        // away a fresh event that arrived immediately after resume.
        self.update(|control| {
            control.mode = Mode::Idle;
            control.enabled = true;
            control.command_deadline = None;
            control.barge = false;
            control.barge_ready_at = None;
            control.epoch += 1;
            control.ignore_until = None;
            if control.debug {
                eprintln!("[{}] [wake] resumed idle", config::log_timestamp());
            }
        });
        self.drain();
        self.drain_barge();
    }

    /// Runtime barge-in mode switch for the Tauri/CLI frontend.
    pub fn set_barge_mode(&self, mode: BargeMode) {
        self.update(|control| {
            control.voice_barge_mode = mode;
            if control.debug {
                eprintln!(
                    "[{}] [wake] barge mode={} loopback_healthy={}",
                    config::log_timestamp(),
                    mode.as_str(),
                    self.loopback_healthy.load(Ordering::SeqCst)
                );
            }
        });
    }

    pub fn loopback_healthy(&self) -> bool {
        self.loopback_healthy.load(Ordering::SeqCst)
    }

    /// Idle listening while JARVIS speaks. In this mode a bare "стоп" /
    /// "хватит" also interrupts playback, not only the wake word.
    pub fn start_barge(&self) {
        self.update(|control| {
            control.mode = Mode::Idle;
            control.enabled = true;
            control.command_deadline = None;
            control.barge = true;
            control.barge_ready_at = Some(Instant::now() + control.barge_warmup);
            control.epoch += 1;
            control.ignore_until = None;
            if control.debug {
                eprintln!(
                    "[{}] [wake] barge-in listening mode={} warmup={}ms",
                    config::log_timestamp(),
                    control.voice_barge_mode.as_str(),
                    control.barge_warmup.as_millis()
                );
            }
        });
        self.drain();
        self.drain_barge();
    }

    pub fn end_barge(&self) {
        self.update(|control| {
            control.barge = false;
            control.barge_ready_at = None;
            control.epoch += 1;
            if control.debug {
                eprintln!("[{}] [wake] barge-in stopped", config::log_timestamp());
            }
        });
        self.drain();
        self.drain_barge();
    }

    pub fn stop_barge(&self) {
        self.end_barge();
    }

    /// Start a follow-up window without requiring the wake word. Used for
    /// ChatGPT-style continuous conversation after an answer.
    pub fn arm_followup(&self) {
        self.arm_followup_with_guard(true);
    }

    /// Open a follow-up window. `echo_guard` briefly ignores microphone input
    /// after natural TTS completion; barge-in wake windows skip it so the
    /// first syllable of the user's command is not clipped.
    pub fn arm_followup_with_guard(&self, echo_guard: bool) {
        self.update(|control| {
            let timeout = control.command_timeout;
            control.mode = Mode::Command;
            control.enabled = true;
            let now = Instant::now();
            control.command_deadline = Some(now + timeout);
            control.barge = false;
            control.barge_ready_at = None;
            control.ignore_until = echo_guard.then(|| now + Duration::from_millis(ECHO_TAIL_MS));
            control.epoch += 1;
            if control.debug {
                eprintln!(
                    "[{}] [wake] follow-up window (echo guard {}ms)",
                    config::log_timestamp(),
                    if echo_guard { ECHO_TAIL_MS } else { 0 }
                );
            }
        });
        self.drain();
        self.drain_barge();
    }

    pub fn drain(&self) {
        while self.rx.try_recv().is_ok() {}
    }

    pub fn take_last_metrics(&self) -> Option<WakeMetrics> {
        self.last_metrics
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    pub fn barge_handle(&self) -> BargeHandle {
        BargeHandle {
            rx: self.barge_rx.clone(),
            last_metrics: self.last_metrics.clone(),
        }
    }

    fn drain_barge(&self) {
        if let Ok(rx) = self.barge_rx.lock() {
            while rx.try_recv().is_ok() {}
        }
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
            && self
                .thread
                .as_ref()
                .map(|thread| !thread.is_finished())
                .unwrap_or(false)
    }

    pub fn stop(&mut self) {
        self.update(|control| {
            control.stop = true;
            control.enabled = false;
            control.epoch += 1;
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn update(&self, update: impl FnOnce(&mut Control)) {
        if let Ok(mut control) = self.control.lock() {
            update(&mut control);
        }
    }
}

impl Drop for WakeHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ListenerControl {
    control: Arc<Mutex<Control>>,
    loopback_healthy: Arc<AtomicBool>,
}

struct LoopbackState {
    capture: Option<audio::LoopbackCapture>,
    frames: Option<audio::LoopbackFrames>,
    aec: Option<audio::AecProcessor>,
}

fn open_loopback_state(
    cfg: &Config,
    healthy: &Arc<AtomicBool>,
    warned: &mut bool,
) -> LoopbackState {
    if !cfg.aec_enabled && !cfg.noise_suppression {
        healthy.store(false, Ordering::SeqCst);
        return LoopbackState {
            capture: None,
            frames: None,
            aec: None,
        };
    }

    // Noise suppression works without loopback; echo cancellation needs it.
    if !cfg.aec_enabled {
        healthy.store(false, Ordering::SeqCst);
        let aec = match audio::AecProcessor::new_with(false, cfg.noise_suppression) {
            Ok(processor) => {
                *warned = false;
                Some(processor)
            }
            Err(err) => {
                if !*warned {
                    eprintln!("ns: sonora init failed ({err}); noise suppression disabled");
                    *warned = true;
                }
                None
            }
        };
        return LoopbackState {
            capture: None,
            frames: None,
            aec,
        };
    }

    match audio::open_loopback_capture_with_health(healthy.clone()) {
        Ok(capture) => {
            let frames = Some(capture.frames.clone());
            let aec = match audio::AecProcessor::new_with(cfg.aec_enabled, cfg.noise_suppression) {
                Ok(processor) => {
                    *warned = false;
                    Some(processor)
                }
                Err(err) => {
                    if !*warned {
                        eprintln!("aec: sonora init failed ({err}); echo cancellation disabled");
                        *warned = true;
                    }
                    healthy.store(false, Ordering::SeqCst);
                    None
                }
            };
            LoopbackState {
                capture: Some(capture),
                frames,
                aec,
            }
        }
        Err(err) => {
            if !*warned {
                eprintln!("aec: loopback недоступен ({err}); работаю без эхоподавления");
                *warned = true;
            }
            healthy.store(false, Ordering::SeqCst);
            // Even without loopback the NS-only processor still cleans the mic.
            let aec = cfg
                .noise_suppression
                .then(|| audio::AecProcessor::new_with(false, true).ok())
                .flatten();
            LoopbackState {
                capture: None,
                frames: None,
                aec,
            }
        }
    }
}

fn live_barge_ready(
    mode: BargeMode,
    aec_enabled: bool,
    aec_ready: bool,
    loopback_present: bool,
    loopback_healthy: bool,
    warmup_ready: bool,
) -> bool {
    mode == BargeMode::Live
        && aec_enabled
        && aec_ready
        && loopback_present
        && loopback_healthy
        && warmup_ready
}

fn run_listener(
    cfg: Config,
    event_tx: mpsc::Sender<WakeEvent>,
    barge_tx: mpsc::Sender<WakeEvent>,
    last_metrics: Arc<Mutex<Option<WakeMetrics>>>,
    listener_control: ListenerControl,
    alive: Arc<AtomicBool>,
    ready: SyncSender<std::result::Result<(), String>>,
) -> Result<()> {
    let ListenerControl {
        control,
        loopback_healthy,
    } = listener_control;
    // ~22 s of 48 kHz stereo audio: enough buffer for a long STT pass without
    // dropping the user's next wake word.
    let (audio_tx, audio_rx) = mpsc::sync_channel::<Vec<f32>>(512);
    let (stream, native_rate, input_needs_rebuild) = match open_input_stream(&cfg, audio_tx) {
        Ok(value) => value,
        Err(err) => {
            let _ = ready.send(Err(err.to_string()));
            alive.store(false, Ordering::SeqCst);
            return Ok(());
        }
    };
    let input_name = audio::input_name(&cfg);
    let mut loopback_route = audio::is_loopback_route(&input_name, &audio::default_output_name());
    if loopback_route && cfg.voice_barge_mode == BargeMode::Live {
        eprintln!(
            "wake: live barge-in disabled: input «{input_name}» is a render loopback of the current output"
        );
    }

    if let Err(err) = stream.play() {
        let _ = ready.send(Err(format!("не удалось запустить микрофон: {err}")));
        alive.store(false, Ordering::SeqCst);
        return Ok(());
    }

    let mut loopback_warned = false;
    let initial_loopback = open_loopback_state(&cfg, &loopback_healthy, &mut loopback_warned);
    let mut loopback = initial_loopback.capture;
    let mut loopback_frames = initial_loopback.frames;
    let mut aec = initial_loopback.aec;
    let mut route_epoch = audio::output_route_epoch();
    let mut loopback_rebuild_due = loopback.is_none() || aec.is_none();
    let mut loopback_retry_at = Instant::now();
    let mut loopback_backoff = Duration::from_millis(500);
    let loopback_present = loopback_frames.is_some();
    let loopback_ok = loopback_healthy.load(Ordering::SeqCst);
    let initial_live = !loopback_route
        && live_barge_ready(
            cfg.voice_barge_mode,
            cfg.aec_enabled,
            aec.is_some(),
            loopback_present,
            loopback_ok,
            true,
        );
    if cfg.debug {
        eprintln!(
            "[{}] [wake] aec={} ns={} loopback={} barge_mode={} live_barge={}",
            config::log_timestamp(),
            cfg.aec_enabled && aec.is_some() && loopback_present && loopback_ok,
            cfg.noise_suppression && aec.is_some(),
            loopback_present,
            cfg.voice_barge_mode.as_str(),
            initial_live
        );
    }

    // Segment collection stays non-blocking: closed VAD segments go through a
    // small bounded queue to a dedicated STT thread. If the transcriber falls
    // behind, new segments are dropped instead of stalling microphone capture.
    let (segment_tx, segment_rx) = mpsc::sync_channel::<(u64, ClosedSegment)>(4);
    let pending = Arc::new(AtomicUsize::new(0));
    let stt_worker = {
        let cfg = cfg.clone();
        let control = control.clone();
        let event_tx = event_tx.clone();
        let barge_tx = barge_tx.clone();
        let last_metrics = last_metrics.clone();
        let pending = pending.clone();
        match thread::Builder::new()
            .name("jarvis-stt".to_string())
            .spawn(move || {
                stt_worker_loop(
                    cfg,
                    control,
                    event_tx,
                    barge_tx,
                    last_metrics,
                    segment_rx,
                    pending,
                )
            }) {
            Ok(worker) => worker,
            Err(err) => {
                let _ = ready.send(Err(format!("не удалось запустить STT worker: {err}")));
                alive.store(false, Ordering::SeqCst);
                return Ok(());
            }
        }
    };

    if ready.send(Ok(())).is_err() {
        drop(segment_tx);
        let _ = stt_worker.join();
        return Ok(());
    }

    let mut resampler = audio::Resampler::new(native_rate);
    let mut segmenter = Segmenter::new(&cfg);
    let mut frame_buf: Vec<f32> = Vec::with_capacity(audio::AEC_FRAME_SAMPLES * 2);
    let mut capture_buf: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 2);
    let mut last_audio = Instant::now();
    let mut last_deadline_extend: Option<Instant> = None;
    let mut last_epoch = control
        .lock()
        .map(|control| control.epoch)
        .unwrap_or_default();

    loop {
        let (
            stop,
            enabled,
            mut mode,
            mut barge,
            mut deadline,
            ignore_until,
            epoch,
            voice_barge_mode,
            mut barge_ready_at,
        ) = {
            let control = match control.lock() {
                Ok(control) => control,
                Err(_) => break,
            };
            (
                control.stop,
                control.enabled,
                control.mode,
                control.barge,
                control.command_deadline,
                control.ignore_until,
                control.epoch,
                control.voice_barge_mode,
                control.barge_ready_at,
            )
        };

        if stop {
            break;
        }

        if input_needs_rebuild.swap(false, Ordering::SeqCst) {
            eprintln!("wake: аудиовход изменился или вернул ошибку, перезапускаю слушатель");
            break;
        }

        let route_epoch_now = audio::output_route_epoch();
        let route_changed = route_epoch_now != route_epoch;
        if route_changed {
            route_epoch = route_epoch_now;
            loopback_route = audio::is_loopback_route(&input_name, &audio::default_output_name());
            if loopback_route && cfg.voice_barge_mode == BargeMode::Live {
                eprintln!(
                    "wake: live barge-in disabled: input «{input_name}» is a render loopback of the current output"
                );
            }
        }
        let stream_invalid = loopback
            .as_ref()
            .is_some_and(|capture| capture.needs_rebuild.swap(false, Ordering::SeqCst));
        if route_changed || stream_invalid {
            drop(loopback.take());
            loopback_frames = None;
            aec = None;
            loopback_healthy.store(false, Ordering::SeqCst);
            loopback_rebuild_due = true;
        }

        if cfg.aec_enabled && loopback_rebuild_due && Instant::now() >= loopback_retry_at {
            let rebuilt = open_loopback_state(&cfg, &loopback_healthy, &mut loopback_warned);
            if rebuilt.capture.is_some() && rebuilt.aec.is_some() {
                loopback = rebuilt.capture;
                loopback_frames = rebuilt.frames;
                aec = rebuilt.aec;
                loopback_rebuild_due = false;
                loopback_backoff = Duration::from_millis(500);
                loopback_retry_at = Instant::now() + loopback_backoff;
                // A fresh AEC3 instance needs to converge on the new device
                // before live barge-in is allowed again.
                if barge && let Ok(mut control) = control.lock() {
                    let ready = Instant::now() + control.barge_warmup;
                    control.barge_ready_at = Some(ready);
                    barge_ready_at = Some(ready);
                }
                if cfg.debug {
                    eprintln!(
                        "[{}] [wake] loopback rebuilt; live barge ready",
                        config::log_timestamp()
                    );
                }
            } else {
                drop(rebuilt.capture);
                loopback_retry_at = Instant::now() + loopback_backoff;
                loopback_backoff = (loopback_backoff * 2).min(Duration::from_millis(2_000));
            }
        }

        if epoch != last_epoch {
            last_epoch = epoch;
            audio::set_input_level(0.0);
            resampler.reset();
            segmenter.reset();
            frame_buf.clear();
            capture_buf.clear();
            last_deadline_extend = None;
            if let Some(queue) = &loopback_frames
                && let Ok(mut queue) = queue.try_lock()
            {
                queue.clear();
            }
            // Audio captured while paused/TTS is stale. Drop the whole queue,
            // not just the newest sample, or the next wake word gets mixed
            // with JARVIS's own voice.
            while audio_rx.try_recv().is_ok() {}
        }

        if !enabled {
            audio::set_input_level(0.0);
            while audio_rx.try_recv().is_ok() {
                last_audio = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20));
            if mode == Mode::Command && deadline.is_some_and(|deadline| Instant::now() >= deadline)
            {
                timeout(&control, &event_tx, &barge_tx);
            }
            continue;
        }

        // Discard the room's trailing TTS reverb right after a spoken reply.
        if ignore_until.is_some_and(|until| Instant::now() < until) {
            audio::set_input_level(0.0);
            while audio_rx.try_recv().is_ok() {
                last_audio = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }

        match audio_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(chunk) => {
                last_audio = Instant::now();
                let mut pcm = Vec::with_capacity(chunk.len() / 2);
                resampler.push(&chunk, &mut pcm);
                frame_buf.extend_from_slice(&pcm);

                while frame_buf.len() >= audio::AEC_FRAME_SAMPLES {
                    let mut aec_frame = [0.0f32; audio::AEC_FRAME_SAMPLES];
                    aec_frame.copy_from_slice(&frame_buf[..audio::AEC_FRAME_SAMPLES]);
                    frame_buf.drain(..audio::AEC_FRAME_SAMPLES);

                    if let Some(processor) = aec.as_mut() {
                        // WASAPI loopback produces nothing while the render
                        // device is silent; never wait for a render frame.
                        if let Some(queue) = loopback_frames.as_ref() {
                            while let Some(render) = queue
                                .try_lock()
                                .ok()
                                .and_then(|mut queue| queue.pop_front())
                            {
                                processor.analyze_render_f32(&render);
                            }
                        }
                        let _ = processor.process_capture_f32(&mut aec_frame);
                    }

                    let frame_rms = (aec_frame.iter().map(|sample| sample * sample).sum::<f32>()
                        / aec_frame.len() as f32)
                        .sqrt();
                    audio::set_input_level(normalize_input_level(frame_rms));

                    capture_buf.extend_from_slice(&aec_frame);
                    if capture_buf.len() < FRAME_SAMPLES {
                        continue;
                    }

                    let segment = segmenter.feed(&capture_buf[..FRAME_SAMPLES], barge);
                    capture_buf.drain(..FRAME_SAMPLES);
                    if let Some(segment) = segment {
                        pending.fetch_add(1, Ordering::SeqCst);
                        match segment_tx.try_send((epoch, segment)) {
                            Ok(()) => {}
                            Err(mpsc::TrySendError::Full(_)) => {
                                pending.fetch_sub(1, Ordering::SeqCst);
                                eprintln!("wake: очередь STT заполнена, сегмент отброшен");
                            }
                            Err(mpsc::TrySendError::Disconnected(_)) => {
                                pending.fetch_sub(1, Ordering::SeqCst);
                                eprintln!("wake: STT worker остановлен");
                                break;
                            }
                        }
                    } else if mode == Mode::Command
                        && segmenter.is_speech()
                        && last_deadline_extend
                            .is_none_or(|at| at.elapsed() >= Duration::from_millis(200))
                    {
                        // The user is still talking. Keep the command window
                        // open instead of timing out mid-phrase, but do not
                        // take the control lock on every 20 ms frame.
                        if let Ok(mut control) = control.lock() {
                            let extended = Instant::now() + control.command_timeout;
                            control.command_deadline = Some(extended);
                            deadline = Some(extended);
                        }
                        last_deadline_extend = Some(Instant::now());
                    }

                    let warmup_ready = barge_ready_at.is_none_or(|at| Instant::now() >= at);
                    let live_barge = !loopback_route
                        && live_barge_ready(
                            voice_barge_mode,
                            cfg.aec_enabled,
                            aec.is_some(),
                            loopback_frames.is_some(),
                            loopback_healthy.load(Ordering::SeqCst),
                            warmup_ready,
                        );
                    if barge
                        && live_barge
                        && segmenter.is_speech()
                        && segmenter.speech_run_ms() >= cfg.barge_speech_trigger_ms
                    {
                        let extended = arm_realtime_barge_control(&control).unwrap_or_else(|| {
                            Instant::now() + Duration::from_secs(cfg.wake_timeout_secs)
                        });
                        let _ = barge_tx.send(WakeEvent::BargeSpeechStart);
                        barge = false;
                        mode = Mode::Command;
                        deadline = Some(extended);
                        last_deadline_extend = Some(Instant::now());
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                audio::set_input_level(0.0);
                if last_audio.elapsed() > Duration::from_secs(5) {
                    eprintln!("wake: микрофон перестал присылать аудио, перезапускаю слушатель");
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let (current_mode, current_deadline) = control
            .lock()
            .map(|control| (control.mode, control.command_deadline))
            .unwrap_or((mode, deadline));
        if current_mode == Mode::Command
            && !segmenter.is_speech()
            && pending.load(Ordering::SeqCst) == 0
            && current_deadline.is_some_and(|deadline| Instant::now() >= deadline)
        {
            timeout(&control, &event_tx, &barge_tx);
        }
    }

    audio::set_input_level(0.0);
    drop(stream);
    // Invalidate in-flight STT work when the listener itself goes down, then
    // let the worker finish the current call and exit.
    if let Ok(mut control) = control.lock() {
        control.epoch += 1;
    }
    drop(segment_tx);
    if stt_worker.join().is_err() {
        eprintln!("wake: STT worker завершился с паникой");
    }
    Ok(())
}

fn segment_is_active(control: &Control, epoch: u64) -> bool {
    !control.stop && control.enabled && control.epoch == epoch
}

/// Dedicated STT thread: pops closed segments, drops stale epochs/paused audio,
/// then runs `process_segment` without blocking microphone capture.
fn stt_worker_loop(
    cfg: Config,
    control: Arc<Mutex<Control>>,
    event_tx: mpsc::Sender<WakeEvent>,
    barge_tx: mpsc::Sender<WakeEvent>,
    last_metrics: Arc<Mutex<Option<WakeMetrics>>>,
    rx: Receiver<(u64, ClosedSegment)>,
    pending: Arc<AtomicUsize>,
) {
    let mut sequence = 0u64;
    while let Ok((epoch, segment)) = rx.recv() {
        let mode = control.lock().ok().and_then(|control| {
            if segment_is_active(&control, epoch) {
                Some(control.mode)
            } else {
                None
            }
        });
        let Some(mode) = mode else {
            pending.fetch_sub(1, Ordering::SeqCst);
            continue;
        };

        sequence += 1;
        let job = SegmentJob {
            epoch,
            mode,
            sequence,
            samples: segment.samples,
            vad_speech_ms: segment.vad_speech_ms,
            vad_tail_ms: segment.vad_tail_ms,
            speech_rms: segment.speech_rms,
        };
        // Duck other media only while the STT model is actively processing a
        // voice segment. LLM thinking/tools and TTS playback leave audio alone.
        let _stt_duck = if cfg.audio_duck_enabled {
            crate::windows_media::AudioDuckGuard::acquire(cfg.audio_duck_level)
        } else {
            None
        };
        if let Err(err) = process_segment(&cfg, &control, &event_tx, &barge_tx, &last_metrics, job)
        {
            eprintln!("wake: сегмент пропущен: {err}");
        }
        pending.fetch_sub(1, Ordering::SeqCst);
    }
}

fn timeout(
    control: &Arc<Mutex<Control>>,
    event_tx: &mpsc::Sender<WakeEvent>,
    barge_tx: &mpsc::Sender<WakeEvent>,
) {
    let _ = event_tx.send(WakeEvent::Timeout);
    let _ = barge_tx.send(WakeEvent::Timeout);
    if let Ok(mut control) = control.lock() {
        if control.debug {
            eprintln!(
                "[{}] [wake] command window timeout",
                config::log_timestamp()
            );
        }
        // Return to idle wake-word listening. Clearing `enabled` here would
        // permanently freeze the listener until an external resume().
        control.mode = Mode::Idle;
        control.command_deadline = None;
        control.barge = false;
        control.barge_ready_at = None;
        control.ignore_until = None;
        control.epoch += 1;
    }
}

/// Extend the command window without resetting the VAD/audio queue. Used when
/// the transcript was just a thinking noise and the user is still speaking.
fn extend_command_control(control: &Arc<Mutex<Control>>) {
    if let Ok(mut control) = control.lock() {
        let timeout = control.command_timeout;
        control.enabled = true;
        control.mode = Mode::Command;
        control.command_deadline = Some(Instant::now() + timeout);
        control.ignore_until = None;
        if control.debug {
            eprintln!(
                "[{}] [wake] command window extended after filler",
                config::log_timestamp()
            );
        }
    }
}

fn pause_control(control: &Arc<Mutex<Control>>) {
    if let Ok(mut control) = control.lock() {
        control.enabled = false;
        control.mode = Mode::Idle;
        control.command_deadline = None;
        control.barge = false;
        control.barge_ready_at = None;
        control.ignore_until = None;
        control.epoch += 1;
    }
}

/// Switch barge listening into a normal command window without clearing the
/// epoch or segmenter state. The pre-roll and first syllables must survive.
fn arm_realtime_barge_control(control: &Arc<Mutex<Control>>) -> Option<Instant> {
    if let Ok(mut control) = control.lock() {
        control.mode = Mode::Command;
        control.barge = false;
        let deadline = Instant::now() + control.command_timeout;
        control.command_deadline = Some(deadline);
        Some(deadline)
    } else {
        None
    }
}

/// Arm the command window before the acknowledgement beep. Otherwise the
/// first syllables of a command spoken right after the wake word would land
/// while the listener is still paused.
fn arm_command_control(control: &Arc<Mutex<Control>>) {
    if let Ok(mut control) = control.lock() {
        let timeout = control.command_timeout;
        control.enabled = true;
        control.mode = Mode::Command;
        control.command_deadline = Some(Instant::now() + timeout);
        control.ignore_until = None;
        control.epoch += 1;
        if control.debug {
            eprintln!("[{}] [wake] command window armed", config::log_timestamp());
        }
    }
}

fn emit(event_tx: &mpsc::Sender<WakeEvent>, barge_tx: &mpsc::Sender<WakeEvent>, event: WakeEvent) {
    let _ = event_tx.send(event.clone());
    let _ = barge_tx.send(event);
}

fn emit_command(
    event_tx: &mpsc::Sender<WakeEvent>,
    barge_tx: &mpsc::Sender<WakeEvent>,
    last_metrics: &Arc<Mutex<Option<WakeMetrics>>>,
    text: String,
    metrics: WakeMetrics,
) {
    if let Ok(mut slot) = last_metrics.lock() {
        *slot = Some(metrics);
    }
    emit(event_tx, barge_tx, WakeEvent::Command(text));
}

struct SegmentJob {
    epoch: u64,
    mode: Mode,
    sequence: u64,
    samples: Vec<f32>,
    vad_speech_ms: u64,
    vad_tail_ms: u64,
    speech_rms: f32,
}

fn process_segment(
    cfg: &Config,
    control: &Arc<Mutex<Control>>,
    event_tx: &mpsc::Sender<WakeEvent>,
    barge_tx: &mpsc::Sender<WakeEvent>,
    last_metrics: &Arc<Mutex<Option<WakeMetrics>>>,
    job: SegmentJob,
) -> Result<()> {
    let SegmentJob {
        epoch,
        mode,
        sequence,
        samples: segment,
        vad_speech_ms,
        vad_tail_ms,
        speech_rms,
    } = job;
    let debug = cfg.debug || cfg.wake_debug;
    let min_samples = (TARGET_RATE as usize * MIN_SPEECH_MS as usize) / 1000;
    if segment.len() < min_samples {
        return Ok(());
    }

    // The segment may have been waiting behind a previous transcription. Drop
    // it if pause/resume/barge-in changed the epoch while it was queued.
    let (active, barge) = control
        .lock()
        .map(|control| (segment_is_active(&control, epoch), control.barge))
        .unwrap_or((false, false));
    if !active {
        return Ok(());
    }

    // Quiet music/noise used to be transcribed as "Редактор субтитров..."
    // and could even trigger playback. Gate by the energy of voiced frames
    // only: pre-roll and trailing silence must not dilute a short quiet word.
    let gate_rms = if barge {
        cfg.barge_in_min_rms
    } else {
        cfg.wake_min_rms * 0.6
    };
    if speech_rms < gate_rms {
        if debug {
            eprintln!(
                "[{}] [wake] шумовой сегмент отброшен: speech_rms {speech_rms:.4} < {gate_rms:.4} (barge={barge})",
                config::log_timestamp()
            );
        }
        if logs::stt_enabled() {
            logs::write_stt(
                cfg,
                &format!(
                    "segment seq={sequence} epoch={epoch} mode={mode:?} result=skipped reason=below_gate speech_ms={vad_speech_ms} tail_ms={vad_tail_ms} speech_rms={speech_rms:.4} gate_rms={gate_rms:.4}"
                ),
            );
        }
        return Ok(());
    }

    let path = cfg
        .temp_dir
        .join(format!("wake_{}_{sequence}.wav", std::process::id()));
    audio::write_wav(&path, &segment)?;

    // Transcribe the complete utterance once, after the pause. There is no
    // streaming/partial recognition: STT only sees the closed VAD segment.
    let transcribe_started = Instant::now();
    let mut stt_error: Option<String> = None;
    let (heard, stt_engine, stt_ms, aliases_ms) = match stt::transcribe_timed(cfg, &path) {
        Ok(outcome) => {
            let clean_started = Instant::now();
            let cleaned = clean_transcript(&outcome.text);
            let clean_ms = clean_started.elapsed().as_millis() as u64;
            (
                cleaned,
                outcome.engine.to_string(),
                outcome.stt_ms,
                outcome.aliases_ms + clean_ms,
            )
        }
        Err(err) => {
            eprintln!("wake: распознавание: {err}");
            stt_error = Some(format!("{err:#}"));
            let fallback_engine = if cfg.stt_mode == crate::config::SpeechMode::Api {
                "api".to_string()
            } else {
                cfg.stt_engine.clone()
            };
            (String::new(), fallback_engine, 0, 0)
        }
    };
    if logs::stt_enabled() {
        let elapsed_ms = transcribe_started.elapsed().as_millis() as u64;
        match stt_error.as_deref() {
            Some(err) => {
                let reason = err.lines().next().unwrap_or(err);
                logs::write_stt(
                    cfg,
                    &format!(
                        "segment seq={sequence} epoch={epoch} mode={mode:?} result=error engine={stt_engine} audio_ms={:.0} speech_ms={vad_speech_ms} tail_ms={vad_tail_ms} speech_rms={speech_rms:.4} stt_ms={stt_ms} aliases_ms={aliases_ms} elapsed_ms={elapsed_ms} error={reason:?}",
                        segment.len() as f32 / TARGET_RATE as f32 * 1000.0
                    ),
                );
            }
            None => {
                logs::write_stt(
                    cfg,
                    &format!(
                        "segment seq={sequence} epoch={epoch} mode={mode:?} result=ok engine={stt_engine} audio_ms={:.0} speech_ms={vad_speech_ms} tail_ms={vad_tail_ms} speech_rms={speech_rms:.4} stt_ms={stt_ms} aliases_ms={aliases_ms} elapsed_ms={elapsed_ms} chars={}",
                        segment.len() as f32 / TARGET_RATE as f32 * 1000.0,
                        heard.chars().count()
                    ),
                );
            }
        }
    }

    // A long transcription can overlap a pause/resume/barge-in switch. Never
    // emit an event for audio captured in the previous epoch.
    if !control
        .lock()
        .map(|control| segment_is_active(&control, epoch))
        .unwrap_or(false)
    {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }

    if debug {
        eprintln!(
            "[{}] [wake] {:.2} с (speech={}ms, tail={}ms, speech_rms={speech_rms:.4}, stt={}={}ms, aliases={}ms), heard: {}",
            config::log_timestamp(),
            segment.len() as f32 / TARGET_RATE as f32,
            vad_speech_ms,
            vad_tail_ms,
            stt_engine,
            stt_ms,
            aliases_ms,
            if heard.is_empty() {
                "(пусто)"
            } else {
                &heard
            }
        );
    }

    let metrics = WakeMetrics {
        vad_speech_ms,
        vad_tail_ms,
        stt_engine,
        stt_ms,
        aliases_ms,
    };

    match mode {
        Mode::Command => {
            if debug {
                eprintln!(
                    "[{}] [wake] final command: {heard}",
                    config::log_timestamp()
                );
            }
            // The user may repeat the wake word during a follow-up window.
            let text = match match_wake(&heard, &cfg.wake_words) {
                Some(rest) if rest.trim().is_empty() => {
                    let _ = std::fs::remove_file(&path);
                    arm_command_control(control);
                    emit(event_tx, barge_tx, WakeEvent::Wake);
                    return Ok(());
                }
                Some(rest) => rest,
                None => heard,
            };
            if !text.trim().is_empty() && is_filler_command(&text) {
                let _ = std::fs::remove_file(&path);
                if debug {
                    eprintln!(
                        "[{}] [wake] filler ignored: {text:?}",
                        config::log_timestamp()
                    );
                }
                extend_command_control(control);
                return Ok(());
            }
            let _ = std::fs::remove_file(&path);
            if text.trim().is_empty() {
                timeout(control, event_tx, barge_tx);
            } else {
                pause_control(control);
                emit_command(
                    event_tx,
                    barge_tx,
                    last_metrics,
                    text.trim().to_string(),
                    metrics,
                );
            }
        }
        Mode::Idle => {
            let barge = control.lock().map(|control| control.barge).unwrap_or(false);
            let matched = if cfg.activation_mode == "push_to_talk" && !barge {
                None
            } else {
                match_wake(&heard, &cfg.wake_words).or_else(|| {
                    if barge {
                        match_wake_anywhere(&heard, &cfg.wake_words)
                    } else {
                        None
                    }
                })
            };

            if let Some(remainder) = matched {
                let _ = std::fs::remove_file(&path);
                if remainder.trim().is_empty() {
                    if debug {
                        eprintln!(
                            "[{}] [wake] wake word matched (barge={barge})",
                            config::log_timestamp()
                        );
                    }
                    arm_command_control(control);
                    emit(event_tx, barge_tx, WakeEvent::Wake);
                } else {
                    let cmd = remainder.trim().to_string();
                    if debug {
                        eprintln!(
                            "[{}] [wake] wake+command matched (barge={barge}): {cmd}",
                            config::log_timestamp()
                        );
                    }
                    pause_control(control);
                    emit_command(event_tx, barge_tx, last_metrics, cmd, metrics);
                }
            } else if barge && heard.split_whitespace().count() <= 5 && is_stop_phrase(&heard) {
                if debug {
                    eprintln!(
                        "[{}] [wake] barge stop phrase matched: {heard}",
                        config::log_timestamp()
                    );
                }
                pause_control(control);
                let _ = std::fs::remove_file(&path);
                emit_command(
                    event_tx,
                    barge_tx,
                    last_metrics,
                    "стоп".to_string(),
                    metrics,
                );
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    Ok(())
}

fn clean_transcript(text: &str) -> String {
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace("[BLANK_AUDIO]", " ")
        .replace("[BLANK AUDIO]", " ");
    stt::filter_hallucinations(&joined)
        .trim()
        .trim_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '"' | '\'' | '«' | '»' | '“' | '”' | '-' | '—' | '–')
        })
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_input_stream(
    cfg: &Config,
    tx: SyncSender<Vec<f32>>,
) -> Result<(cpal::Stream, u32, Arc<AtomicBool>)> {
    let device = audio::pick_device(cfg)?;
    println!("wake: микрофон {device}");

    let supported = device.default_input_config()?;
    let sample_format = supported.sample_format();
    let supported_buffer = *supported.buffer_size();
    let default_config: cpal::StreamConfig = supported.into();
    let rate = default_config.sample_rate;
    let channels = default_config.channels as usize;

    let mut stream_config = default_config;
    if let cpal::SupportedBufferSize::Range { min, max } = supported_buffer {
        let frames = 2048u32.clamp(min, max);
        stream_config.buffer_size = cpal::BufferSize::Fixed(frames);
    }

    let input_needs_rebuild = Arc::new(AtomicBool::new(false));

    let build = |config: cpal::StreamConfig| -> Result<cpal::Stream> {
        let tx = tx.clone();
        let flag = input_needs_rebuild.clone();
        let err_fn = move |err: cpal::Error| {
            let text = err.to_string();
            if !text.contains("buffer underrun or overrun") {
                flag.store(true, Ordering::SeqCst);
                eprintln!("wake audio input error: {text}");
            }
        };
        match sample_format {
            SampleFormat::F32 => Ok(device.build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    send_mono(data.iter().copied(), channels, &tx);
                },
                err_fn,
                None,
            )?),
            SampleFormat::I16 => Ok(device.build_input_stream(
                config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    send_mono(
                        data.iter().map(|&value| value as f32 / 32768.0),
                        channels,
                        &tx,
                    );
                },
                err_fn,
                None,
            )?),
            SampleFormat::U16 => Ok(device.build_input_stream(
                config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    send_mono(
                        data.iter().map(|&value| (value as f32 - 32768.0) / 32768.0),
                        channels,
                        &tx,
                    );
                },
                err_fn,
                None,
            )?),
            other => bail!("неподдерживаемый формат входа: {other:?}"),
        }
    };

    let stream = match build(stream_config) {
        Ok(stream) => stream,
        Err(err) => {
            eprintln!("wake: фиксированный буфер отклонён ({err}), пробую стандартный");
            build(default_config)?
        }
    };

    Ok((stream, rate, input_needs_rebuild))
}

fn send_mono(samples: impl Iterator<Item = f32>, channels: usize, tx: &SyncSender<Vec<f32>>) {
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
    if !mono.is_empty() {
        // Never block the audio callback. If the worker is busy, dropping a
        // chunk is better than an audible glitch or a deadlock.
        let _ = tx.try_send(mono);
    }
}

#[derive(Default)]
struct SpeechEnergy {
    sum_squares: f64,
    samples: usize,
}

impl SpeechEnergy {
    fn add_frame(&mut self, frame: &[f32]) {
        for &sample in frame {
            self.sum_squares += f64::from(sample) * f64::from(sample);
        }
        self.samples += frame.len();
    }

    fn rms(&self) -> f32 {
        if self.samples == 0 {
            0.0
        } else {
            (self.sum_squares / self.samples as f64).sqrt() as f32
        }
    }
}

enum SegmentState {
    Idle,
    Speech {
        samples: Vec<f32>,
        speech_frames: usize,
        silence_frames: usize,
        energy: SpeechEnergy,
    },
}

struct ClosedSegment {
    samples: Vec<f32>,
    vad_speech_ms: u64,
    vad_tail_ms: u64,
    speech_rms: f32,
}

struct Segmenter {
    vad: Vad,
    pre_roll: VecDeque<[f32; FRAME_SAMPLES]>,
    pre_roll_max: usize,
    state: SegmentState,
    speech_run: usize,
    consecutive_speech_frames: usize,
    trigger_energy: SpeechEnergy,
    min_rms: f32,
    barge_min_rms: f32,
    silence_frames_needed: usize,
    min_speech_frames: usize,
    max_frames: usize,
    vad_mode: String,
    debug: bool,
}

impl Segmenter {
    fn new(cfg: &Config) -> Self {
        Self::from_settings(
            cfg.wake_min_rms,
            cfg.barge_in_min_rms,
            cfg.wake_silence_ms,
            cfg.wake_max_segment_secs,
            &cfg.wake_vad_mode,
            cfg.debug || cfg.wake_debug,
        )
    }

    fn from_settings(
        min_rms: f32,
        barge_min_rms: f32,
        silence_ms: u64,
        max_segment_secs: u64,
        vad_mode: &str,
        debug: bool,
    ) -> Self {
        Segmenter {
            vad: new_vad(vad_mode_enum(vad_mode)),
            pre_roll: VecDeque::new(),
            pre_roll_max: (PREROLL_MS / FRAME_MS).max(1) as usize,
            state: SegmentState::Idle,
            speech_run: 0,
            consecutive_speech_frames: 0,
            trigger_energy: SpeechEnergy::default(),
            min_rms,
            barge_min_rms,
            silence_frames_needed: silence_ms.div_ceil(FRAME_MS).max(1) as usize,
            min_speech_frames: (MIN_SPEECH_MS / FRAME_MS).max(1) as usize,
            max_frames: if max_segment_secs == 0 {
                (UNBOUNDED_SEGMENT_CAP_SECS * 1_000 / FRAME_MS) as usize
            } else {
                (max_segment_secs * 1_000 / FRAME_MS).max(1) as usize
            },
            vad_mode: vad_mode.to_string(),
            debug,
        }
    }

    fn feed(&mut self, frame: &[f32], barge: bool) -> Option<ClosedSegment> {
        let mut pcm = [0i16; FRAME_SAMPLES];
        for (destination, &sample) in pcm.iter_mut().zip(frame.iter()) {
            *destination = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        }
        let sample_count = frame.len().min(FRAME_SAMPLES);
        let voiced = self
            .vad
            .is_voice_segment(&pcm[..sample_count])
            .unwrap_or(false);
        self.feed_frame(frame, voiced, barge)
    }

    fn feed_frame(&mut self, frame: &[f32], voiced: bool, barge: bool) -> Option<ClosedSegment> {
        let rms = (frame.iter().map(|sample| sample * sample).sum::<f32>()
            / frame.len().max(1) as f32)
            .sqrt();
        let active_min_rms = if barge {
            self.barge_min_rms
        } else {
            self.min_rms
        };
        let speech = voiced && rms >= active_min_rms;
        if speech {
            self.consecutive_speech_frames += 1;
        } else {
            self.consecutive_speech_frames = 0;
        }

        match &mut self.state {
            SegmentState::Idle => {
                let mut snapshot = [0.0f32; FRAME_SAMPLES];
                let sample_count = frame.len().min(FRAME_SAMPLES);
                snapshot[..sample_count].copy_from_slice(&frame[..sample_count]);
                self.pre_roll.push_back(snapshot);
                while self.pre_roll.len() > self.pre_roll_max {
                    self.pre_roll.pop_front();
                }

                if speech {
                    self.speech_run += 1;
                    self.trigger_energy.add_frame(frame);
                    if self.speech_run >= START_SPEECH_FRAMES {
                        let mut samples = Vec::new();
                        for chunk in self.pre_roll.drain(..) {
                            samples.extend_from_slice(&chunk);
                        }
                        if self.debug {
                            eprintln!(
                                "[{}] [wake-vad] speech start: rms {:.4}, pre-roll {:.2} с",
                                config::log_timestamp(),
                                rms,
                                samples.len() as f32 / TARGET_RATE as f32
                            );
                        }
                        self.state = SegmentState::Speech {
                            samples,
                            speech_frames: self.speech_run,
                            silence_frames: 0,
                            energy: std::mem::take(&mut self.trigger_energy),
                        };
                        self.speech_run = 0;
                    }
                } else {
                    self.speech_run = 0;
                    self.trigger_energy = SpeechEnergy::default();
                }
                None
            }
            SegmentState::Speech {
                samples,
                speech_frames,
                silence_frames,
                energy,
            } => {
                samples.extend_from_slice(frame);
                if speech {
                    *speech_frames += 1;
                    *silence_frames = 0;
                    energy.add_frame(frame);
                } else {
                    *silence_frames += 1;
                }

                let enough_silence = *silence_frames >= self.silence_frames_needed;
                let enough_speech = *speech_frames >= self.min_speech_frames;
                let too_long =
                    self.max_frames != 0 && samples.len() / FRAME_SAMPLES >= self.max_frames;

                // A click, beep or one short noise blip used to leave the VAD
                // in Speech state until the 15-second cap, blocking commands.
                // If silence is over and there was never enough speech, drop
                // the segment and return to Idle immediately.
                if (enough_silence || too_long) && !enough_speech {
                    if self.debug {
                        eprintln!(
                            "[{}] [wake-vad] blip discarded: speech {:.2} с, total {:.2} с",
                            config::log_timestamp(),
                            *speech_frames as f32 * FRAME_MS as f32 / 1000.0,
                            samples.len() as f32 / TARGET_RATE as f32
                        );
                    }
                    self.state = SegmentState::Idle;
                    self.reset_vad();
                    self.pre_roll.clear();
                    self.speech_run = 0;
                    self.consecutive_speech_frames = 0;
                    self.trigger_energy = SpeechEnergy::default();
                    return None;
                }

                if (enough_silence && enough_speech) || too_long {
                    let vad_speech_ms = (*speech_frames as u64) * FRAME_MS;
                    let vad_tail_ms = (*silence_frames as u64) * FRAME_MS;
                    let speech_rms = energy.rms();
                    if self.debug {
                        eprintln!(
                            "[{}] [wake-vad] segment end: speech {:.2} с ({vad_speech_ms}ms), silence {:.2} с ({vad_tail_ms}ms), total {:.2} с, speech_rms {:.4}",
                            config::log_timestamp(),
                            *speech_frames as f32 * FRAME_MS as f32 / 1000.0,
                            *silence_frames as f32 * FRAME_MS as f32 / 1000.0,
                            samples.len() as f32 / TARGET_RATE as f32,
                            speech_rms
                        );
                    }
                    let finished = match std::mem::replace(&mut self.state, SegmentState::Idle) {
                        SegmentState::Speech { samples, .. } => samples,
                        SegmentState::Idle => Vec::new(),
                    };
                    self.reset_vad();
                    self.pre_roll.clear();
                    self.speech_run = 0;
                    self.consecutive_speech_frames = 0;
                    self.trigger_energy = SpeechEnergy::default();
                    Some(ClosedSegment {
                        samples: finished,
                        vad_speech_ms,
                        vad_tail_ms,
                        speech_rms,
                    })
                } else {
                    None
                }
            }
        }
    }

    fn is_speech(&self) -> bool {
        matches!(self.state, SegmentState::Speech { .. })
    }

    fn speech_run_ms(&self) -> u64 {
        self.consecutive_speech_frames as u64 * FRAME_MS
    }

    fn reset(&mut self) {
        self.reset_vad();
        self.pre_roll.clear();
        self.speech_run = 0;
        self.consecutive_speech_frames = 0;
        self.trigger_energy = SpeechEnergy::default();
        self.state = SegmentState::Idle;
    }

    fn reset_vad(&mut self) {
        // `Vad::reset()` reinitialises the core and drops the rate back to
        // 8 kHz. Restoring rate/mode is cheaper than allocating a new VAD for
        // every closed segment.
        self.vad.reset();
        self.vad.set_sample_rate(SampleRate::Rate16kHz);
        self.vad.set_mode(vad_mode_enum(&self.vad_mode));
    }
}

fn vad_mode_enum(mode: &str) -> VadMode {
    match mode {
        "quality" => VadMode::Quality,
        "low_bitrate" => VadMode::LowBitrate,
        "very_aggressive" => VadMode::VeryAggressive,
        _ => VadMode::Aggressive,
    }
}

fn new_vad(mode: VadMode) -> Vad {
    Vad::new_with_rate_and_mode(SampleRate::Rate16kHz, mode)
}

fn is_stop_phrase(text: &str) -> bool {
    let normalized = text
        .to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>();
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 5 {
        return false;
    }
    let is_stop = |token: &str| {
        matches!(
            token,
            "стоп"
                | "стой"
                | "хватит"
                | "замолчи"
                | "заткнись"
                | "тихо"
                | "отмена"
                | "перестань"
                | "stop"
                | "shut"
                | "quiet"
                | "enough"
        )
    };
    let is_polite = |token: &str| {
        matches!(
            token,
            "пожалуйста" | "please" | "уже" | "now" | "прямо" | "сейчас"
        )
    };
    if is_stop(tokens[0]) || is_stop(tokens[tokens.len() - 1]) {
        return true;
    }
    tokens.len() >= 2 && is_stop(tokens[1]) && tokens[2..].iter().all(|token| is_polite(token))
}

fn is_filler(token: &str) -> bool {
    matches!(
        token,
        // Raw Cyrillic forms.
        "эй"
            | "ей"
            | "окей"
            | "слушай"
            | "привет"
            | "здравствуй"
            | "а"
            | "о"
            | "ну"
            | "так"
            // Transliterated forms; `is_filler` receives normalized tokens.
            | "ey"
            | "yey"
            | "hey"
            | "okey"
            | "okay"
            | "ok"
            | "slushay"
            | "privet"
            | "zdravstvuy"
            | "a"
            | "o"
            | "nu"
            | "tak"
    )
}

fn devoice_final(word: &str) -> String {
    let mut chars: Vec<char> = word.chars().collect();
    if let Some(last) = chars.last_mut()
        && *last == 'z'
    {
        *last = 's';
    }
    chars.into_iter().collect()
}

fn word_eq(expected: &str, actual: &str) -> bool {
    if expected == actual {
        return true;
    }
    let longest = expected.chars().count().max(actual.chars().count());
    if longest <= 3 {
        return false;
    }
    if levenshtein(expected, actual) <= 1 {
        return true;
    }

    // GigaAM often replaces the middle "ви" with a vowel and voices the final
    // "с" ("джарас", "джараз", "джарайс"). Accept only close variants sharing
    // the three-letter stem, so unrelated words stay rejected.
    if longest < 5 {
        return false;
    }
    let prefix: String = expected.chars().take(3).collect();
    let actual_prefix: String = actual.chars().take(3).collect();
    prefix == actual_prefix && levenshtein(&devoice_final(expected), &devoice_final(actual)) <= 2
}

fn word_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn is_filler_token(token: &str) -> bool {
    is_filler(token) || is_filler(&transliterate(token))
}

fn match_phrase_at(tokens: &[String], start: usize, wake: &[String]) -> Option<usize> {
    if wake.is_empty() || start + wake.len() > tokens.len() {
        return None;
    }
    let matched = wake.iter().enumerate().all(|(index, expected)| {
        word_eq(
            &transliterate(expected),
            &transliterate(&tokens[start + index]),
        )
    });
    matched.then_some(start + wake.len())
}

/// Match the wake phrase at the start of the utterance (optionally after
/// fillers such as "эй", "слушай", "ну"). Returns the command remainder.
/// A short "м", "э", "ну" after the wake word is a thinking noise, not a
/// command. Treat it as a filler and keep the command window open.
fn is_filler_command(text: &str) -> bool {
    let tokens = word_tokens(text);
    if tokens.is_empty() {
        return true;
    }
    if tokens.len() != 1 {
        return false;
    }
    let word = tokens[0].as_str();
    if matches!(
        word,
        "да" | "нет"
            | "ок"
            | "ok"
            | "стоп"
            | "тише"
            | "громче"
            | "дальше"
            | "пауза"
            | "продолжай"
            | "включи"
            | "выключи"
    ) {
        return false;
    }
    let letters = word.chars().filter(|ch| ch.is_alphabetic()).count();
    if letters <= 2 {
        return true;
    }
    matches!(
        word,
        "сейчас"
            | "короче"
            | "значит"
            | "слушай"
            | "эй"
            | "ой"
            | "блин"
            | "хм"
            | "мм"
            | "ээ"
            | "ага"
            | "угу"
    )
}

fn match_wake(text: &str, wake_words: &[String]) -> Option<String> {
    let tokens = word_tokens(text);
    if tokens.is_empty() {
        return None;
    }

    let mut starts = vec![0usize];
    let mut index = 0usize;
    while index < tokens.len() && is_filler_token(&tokens[index]) {
        index += 1;
        starts.push(index);
    }

    for start in starts {
        for wake in wake_words {
            let wake_tokens = word_tokens(wake);
            if let Some(end) = match_phrase_at(&tokens, start, &wake_tokens) {
                return Some(tokens[end..].join(" "));
            }
        }
    }
    None
}

/// Barge-in variant: JARVIS's own TTS may precede the user's wake word in the
/// same segment, so search at every token position.
fn match_wake_anywhere(text: &str, wake_words: &[String]) -> Option<String> {
    let tokens = word_tokens(text);
    // Only the tail can be the user's live command: earlier tokens are usually
    // JARVIS's own TTS picked up by the microphone. This keeps self-barge from
    // triggering on the assistant's own name.
    let from = tokens.len().saturating_sub(12);
    for start in from..tokens.len() {
        for wake in wake_words {
            let wake_tokens = word_tokens(wake);
            if let Some(end) = match_phrase_at(&tokens, start, &wake_tokens) {
                return Some(tokens[end..].join(" "));
            }
        }
    }
    None
}

fn transliterate(input: &str) -> String {
    let input = input.to_lowercase();
    let chars = input.chars().collect::<Vec<_>>();
    let mut output = String::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == 'д' && chars.get(index + 1) == Some(&'ж') {
            output.push('j');
            index += 2;
            continue;
        }
        let mapped = match ch {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' => "i",
            'й' => "y",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "kh",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "shch",
            'ъ' => "",
            'ы' => "y",
            'ь' => "",
            'э' => "e",
            'ю' => "yu",
            'я' => "ya",
            'ё' => "e",
            other => {
                output.push(other);
                index += 1;
                continue;
            }
        };
        output.push_str(mapped);
        index += 1;
    }
    output
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a = a.chars().collect::<Vec<_>>();
    let b = b.chars().collect::<Vec<_>>();
    let mut previous = (0..=b.len()).collect::<Vec<_>>();
    let mut current = vec![0usize; b.len() + 1];

    for (i, &ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }

    previous[b.len()]
}

/// Offline validation: feed a WAV file through the same VAD, wake model and
/// matcher without opening the microphone.
pub fn test_wav(cfg: &Config, path: &Path) -> Result<()> {
    let recording = audio::read_wav(path)?;
    let mut samples = audio::resample_mono(&recording.raw, recording.rate, recording.channels);
    println!(
        "wake-test: {} ({:.2} с, {} Гц, {} канал(ов))",
        path.display(),
        samples.len() as f32 / TARGET_RATE as f32,
        recording.rate,
        recording.channels
    );
    println!("wake words: {}", cfg.wake_words.join(", "));

    let mut segmenter = Segmenter::new(cfg);
    let mut sequence = 0u64;
    let mut awaiting_command = false;
    let mut found = 0usize;

    // Ensure the final utterance is closed even if the file ends mid-speech.
    samples.extend(std::iter::repeat_n(0.0, TARGET_RATE as usize * 2));

    for chunk in samples.chunks(FRAME_SAMPLES) {
        if chunk.len() < FRAME_SAMPLES {
            break;
        }
        let Some(segment) = segmenter.feed(chunk, false) else {
            continue;
        };
        sequence += 1;
        println!(
            "\n[{sequence}] сегмент {:.2} с (speech={}ms, tail={}ms)",
            segment.samples.len() as f32 / TARGET_RATE as f32,
            segment.vad_speech_ms,
            segment.vad_tail_ms
        );

        let wav = cfg
            .temp_dir
            .join(format!("wake_test_{}_{sequence}.wav", std::process::id()));
        audio::write_wav(&wav, &segment.samples)?;
        let heard = match stt::transcribe(cfg, &wav) {
            Ok(text) => clean_transcript(&text),
            Err(err) => {
                eprintln!("  ошибка распознавания: {err}");
                String::new()
            }
        };
        println!(
            "  STT: {}",
            if heard.is_empty() {
                "(пусто)"
            } else {
                &heard
            }
        );

        if awaiting_command {
            awaiting_command = false;
            let command = heard;
            let _ = std::fs::remove_file(&wav);
            if command.trim().is_empty() {
                println!("  COMMAND: (не расслышал)");
            } else {
                found += 1;
                println!("  COMMAND: {command}");
            }
            continue;
        }

        match match_wake(&heard, &cfg.wake_words) {
            Some(remainder) if remainder.trim().is_empty() => {
                let _ = std::fs::remove_file(&wav);
                found += 1;
                awaiting_command = true;
                println!("  WAKE: да, жду команду");
            }
            Some(remainder) => {
                let _ = std::fs::remove_file(&wav);
                found += 1;
                println!("  COMMAND: {remainder}");
            }
            None => {
                let _ = std::fs::remove_file(&wav);
                println!("  wake word не найден");
            }
        }
    }

    println!("\nитого найдено событий: {found}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Control, FRAME_MS, FRAME_SAMPLES, Mode, Segmenter, UNBOUNDED_SEGMENT_CAP_SECS, WakeEvent,
        WakeHandle, arm_realtime_barge_control, is_filler_command, levenshtein, live_barge_ready,
        match_wake, match_wake_anywhere, new_vad, segment_is_active, transliterate,
    };
    use crate::config::BargeMode;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use webrtc_vad::{SampleRate, VadMode};

    fn words(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn test_handle() -> (
        WakeHandle,
        std::sync::mpsc::Sender<WakeEvent>,
        std::sync::mpsc::Sender<WakeEvent>,
    ) {
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let (barge_tx, barge_rx) = std::sync::mpsc::channel();
        let handle = WakeHandle {
            rx: event_rx,
            barge_rx: Arc::new(Mutex::new(barge_rx)),
            last_metrics: Arc::new(Mutex::new(None)),
            control: Arc::new(Mutex::new(Control::new(Duration::from_secs(8), false))),
            loopback_healthy: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            thread: None,
        };
        (handle, event_tx, barge_tx)
    }

    #[test]
    fn live_barge_gates_on_mode_health_and_warmup() {
        assert!(!live_barge_ready(
            BargeMode::Classic,
            true,
            true,
            true,
            true,
            true
        ));
        assert!(!live_barge_ready(
            BargeMode::Live,
            false,
            true,
            true,
            true,
            true
        ));
        assert!(!live_barge_ready(
            BargeMode::Live,
            true,
            false,
            true,
            true,
            true
        ));
        assert!(!live_barge_ready(
            BargeMode::Live,
            true,
            true,
            false,
            true,
            true
        ));
        assert!(!live_barge_ready(
            BargeMode::Live,
            true,
            true,
            true,
            false,
            true
        ));
        assert!(!live_barge_ready(
            BargeMode::Live,
            true,
            true,
            true,
            true,
            false
        ));
        assert!(live_barge_ready(
            BargeMode::Live,
            true,
            true,
            true,
            true,
            true
        ));
    }

    #[test]
    fn runtime_barge_mode_switch_updates_control() {
        let (handle, _, _) = test_handle();
        handle.set_barge_mode(BargeMode::Live);
        assert_eq!(
            handle.control.lock().unwrap().voice_barge_mode,
            BargeMode::Live
        );
        assert!(!handle.loopback_healthy());
        handle.set_barge_mode(BargeMode::Classic);
        assert_eq!(
            handle.control.lock().unwrap().voice_barge_mode,
            BargeMode::Classic
        );
    }

    #[test]
    fn start_barge_sets_warmup_deadline() {
        let (handle, _, _) = test_handle();
        {
            let mut control = handle.control.lock().unwrap();
            control.barge_warmup = Duration::from_millis(300);
        }
        handle.start_barge();
        let control = handle.control.lock().unwrap();
        assert!(control.barge);
        assert!(control.barge_ready_at.is_some());
    }

    #[test]
    fn timeout_returns_to_enabled_idle_listening() {
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let (barge_tx, barge_rx) = std::sync::mpsc::channel();
        let control = Arc::new(Mutex::new(Control::new(Duration::from_secs(8), false)));
        {
            let mut guard = control.lock().unwrap();
            guard.mode = Mode::Command;
            guard.enabled = true;
            guard.barge = true;
            guard.command_deadline = Some(std::time::Instant::now());
        }

        super::timeout(&control, &event_tx, &barge_tx);

        let guard = control.lock().unwrap();
        assert!(guard.enabled, "timeout must keep the listener enabled");
        assert_eq!(guard.mode, Mode::Idle);
        assert!(!guard.barge);
        assert!(guard.command_deadline.is_none());
        assert!(matches!(event_rx.try_recv(), Ok(WakeEvent::Timeout)));
        assert!(matches!(barge_rx.try_recv(), Ok(WakeEvent::Timeout)));
    }

    #[test]
    fn stale_epoch_segments_are_rejected() {
        let mut control = Control::new(Duration::from_secs(8), false);
        control.epoch = 5;
        assert!(segment_is_active(&control, 5));
        assert!(!segment_is_active(&control, 4));

        control.enabled = false;
        assert!(!segment_is_active(&control, 5));

        control.enabled = true;
        control.stop = true;
        assert!(!segment_is_active(&control, 5));
    }

    #[test]
    fn pause_bumps_epoch_then_drains_stale_events() {
        let (handle, events, barge) = test_handle();
        events
            .send(WakeEvent::Command("stale".to_string()))
            .unwrap();
        barge.send(WakeEvent::Wake).unwrap();

        let before = handle.control.lock().unwrap().epoch;
        handle.pause();

        {
            let control = handle.control.lock().unwrap();
            assert!(!control.enabled);
            assert!(control.epoch > before);
        }
        assert!(handle.rx.try_recv().is_err());
        assert!(handle.barge_rx.lock().unwrap().try_recv().is_err());
    }

    #[test]
    fn mode_switches_bump_epoch_and_drop_stale_events() {
        let (handle, events, barge) = test_handle();
        let epoch = || handle.control.lock().unwrap().epoch;

        events.send(WakeEvent::Wake).unwrap();
        barge.send(WakeEvent::Wake).unwrap();
        let before = epoch();
        handle.resume();
        assert_eq!(epoch(), before + 1);
        assert!(handle.control.lock().unwrap().enabled);
        assert!(handle.rx.try_recv().is_err());
        assert!(handle.barge_rx.lock().unwrap().try_recv().is_err());

        events.send(WakeEvent::Wake).unwrap();
        let before = epoch();
        handle.arm_followup();
        assert_eq!(epoch(), before + 1);
        {
            let control = handle.control.lock().unwrap();
            assert_eq!(control.mode, Mode::Command);
            assert!(control.command_deadline.is_some());
        }
        assert!(handle.rx.try_recv().is_err());

        let before = epoch();
        handle.start_barge();
        assert_eq!(epoch(), before + 1);
        assert!(handle.control.lock().unwrap().barge);

        events
            .send(WakeEvent::Command("stale".to_string()))
            .unwrap();
        barge.send(WakeEvent::Wake).unwrap();
        let before = epoch();
        handle.stop_barge();
        assert_eq!(epoch(), before + 1);
        assert!(!handle.control.lock().unwrap().barge);
        assert!(handle.rx.try_recv().is_err());
        assert!(handle.barge_rx.lock().unwrap().try_recv().is_err());
    }

    #[test]
    fn vad_survives_reset_for_16khz_frames() {
        let mut vad = new_vad(VadMode::Quality);
        let silence = vec![0i16; FRAME_SAMPLES];
        assert!(vad.is_voice_segment(&silence).is_ok());

        vad.reset();
        vad.set_sample_rate(SampleRate::Rate16kHz);
        vad.set_mode(VadMode::Quality);
        assert!(vad.is_voice_segment(&silence).is_ok());
    }

    fn frame(amplitude: f32) -> Vec<f32> {
        vec![amplitude; FRAME_SAMPLES]
    }

    #[test]
    fn input_meter_gates_noise_floor() {
        assert_eq!(super::normalize_input_level(0.0), 0.0);
        assert_eq!(super::normalize_input_level(0.0039), 0.0);
        assert!((super::normalize_input_level(0.006) - 0.05).abs() < 1e-6);
        assert!((super::normalize_input_level(0.12) - 1.0).abs() < 1e-6);
        assert_eq!(super::normalize_input_level(f32::NAN), 0.0);
    }

    #[test]
    fn speech_only_rms_ignores_preroll_and_tail() {
        let mut segmenter = Segmenter::from_settings(0.01, 0.09, 450, 0, "aggressive", false);
        for _ in 0..15 {
            assert!(segmenter.feed_frame(&frame(0.0), false, false).is_none());
        }
        for _ in 0..10 {
            assert!(segmenter.feed_frame(&frame(0.012), true, false).is_none());
        }
        let mut closed = None;
        for _ in 0..23 {
            closed = segmenter.feed_frame(&frame(0.0), false, false);
            if closed.is_some() {
                break;
            }
        }
        let segment = closed.expect("segment should close after 450 ms of silence");
        assert_eq!(segment.vad_speech_ms, 200);
        assert!(
            (segment.speech_rms - 0.012).abs() < 0.0005,
            "voiced-frame RMS should stay near 0.012, got {}",
            segment.speech_rms
        );

        let full_rms = (segment
            .samples
            .iter()
            .map(|sample| sample * sample)
            .sum::<f32>()
            / segment.samples.len() as f32)
            .sqrt();
        assert!(
            full_rms < 0.006,
            "whole-buffer RMS would have been diluted below the old gate, got {full_rms}"
        );
    }

    #[test]
    fn barge_gate_rejects_frames_below_barge_min_rms() {
        let mut wake = Segmenter::from_settings(0.01, 0.015, 450, 0, "aggressive", false);
        for _ in 0..3 {
            wake.feed_frame(&frame(0.012), true, false);
        }
        assert!(wake.is_speech());

        let mut barge = Segmenter::from_settings(0.01, 0.015, 450, 0, "aggressive", false);
        for _ in 0..3 {
            barge.feed_frame(&frame(0.012), true, true);
        }
        assert!(!barge.is_speech());
    }

    #[test]
    fn realtime_barge_switch_preserves_epoch_and_segment() {
        let control = Arc::new(Mutex::new(Control::new(Duration::from_secs(8), false)));
        {
            let mut guard = control.lock().unwrap();
            guard.barge = true;
            guard.epoch = 7;
        }
        let deadline = arm_realtime_barge_control(&control).expect("control lock");
        {
            let guard = control.lock().unwrap();
            assert_eq!(guard.mode, Mode::Command);
            assert!(!guard.barge);
            assert_eq!(guard.epoch, 7, "epoch must not reset the segmenter");
            assert_eq!(guard.command_deadline, Some(deadline));
        }

        let mut segmenter = Segmenter::from_settings(0.01, 0.01, 450, 0, "aggressive", false);
        for _ in 0..10 {
            segmenter.feed_frame(&frame(0.0), false, true);
        }
        for _ in 0..8 {
            segmenter.feed_frame(&frame(0.05), true, true);
        }
        assert!(segmenter.is_speech());
        assert_eq!(segmenter.speech_run_ms(), 160);

        // Continue the same segmenter after the mode switch: pre-roll and the
        // first 160 ms of the interruption must still be in the payload.
        let mut closed = None;
        for _ in 0..5 {
            closed = segmenter.feed_frame(&frame(0.05), true, false);
        }
        for _ in 0..23 {
            closed = segmenter.feed_frame(&frame(0.0), false, false);
            if closed.is_some() {
                break;
            }
        }
        let segment = closed.expect("command segment");
        assert!(segment.samples.len() >= 15 * FRAME_SAMPLES);
    }

    #[test]
    fn zero_segment_cap_keeps_moderate_speech_open() {
        let mut segmenter = Segmenter::from_settings(0.01, 0.09, 450, 0, "aggressive", false);
        for _ in 0..800 {
            assert!(
                segmenter.feed_frame(&frame(0.05), true, false).is_none(),
                "segment closed before the 180 s safety cap"
            );
        }
        assert!(segmenter.is_speech());

        let mut capped = Segmenter::from_settings(0.01, 0.09, 450, 1, "aggressive", false);
        let mut closed = None;
        for _ in 0..60 {
            closed = capped.feed_frame(&frame(0.05), true, false);
            if closed.is_some() {
                break;
            }
        }
        assert!(closed.is_some(), "1 s cap should close a long segment");
    }

    #[test]
    fn zero_segment_cap_closes_at_180s_safety_limit() {
        let mut segmenter = Segmenter::from_settings(0.01, 0.09, 450, 0, "aggressive", false);
        let mut closed = None;
        for _ in 0..(UNBOUNDED_SEGMENT_CAP_SECS * 1_000 / FRAME_MS) {
            closed = segmenter.feed_frame(&frame(0.05), true, false);
            if closed.is_some() {
                break;
            }
        }
        assert!(
            closed.is_some(),
            "0 must still enforce the 180 s safety cap"
        );
    }

    #[test]
    fn followup_arms_echo_tail_guard() {
        let (handle, _, _) = test_handle();
        handle.arm_followup();
        let control = handle.control.lock().unwrap();
        assert_eq!(control.mode, Mode::Command);
        assert!(control.ignore_until.is_some());
    }

    #[test]
    fn transliterates_jarvis() {
        assert_eq!(transliterate("джарвис"), "jarvis");
        assert_eq!(transliterate("Jarvis"), "jarvis");
        assert_eq!(transliterate("джервис"), "jervis");
    }

    #[test]
    fn matches_wake_word_and_keeps_command() {
        let wake = words(&["джарвис"]);
        assert_eq!(
            match_wake("Джарвис, включи музыку", &wake).as_deref(),
            Some("включи музыку")
        );
        assert_eq!(
            match_wake("Эй, Джарвис, который час?", &wake).as_deref(),
            Some("который час")
        );
        assert_eq!(match_wake("Джарвис", &wake).as_deref(), Some(""));
        assert_eq!(
            match_wake("Jarvis play music", &wake).as_deref(),
            Some("play music")
        );
        assert_eq!(match_wake("джервис", &wake).as_deref(), Some(""));
    }

    #[test]
    fn matches_qwen_wake_variants() {
        let wake = words(&["джарвис"]);
        for variant in [
            "Джарвис",
            "Джарис",
            "Джорвис",
            "Джарвес",
            "Джараз",
            "Джарас",
            "Джервис",
            "Джаравис",
            "Джарайс",
            "Jarvis",
        ] {
            assert!(
                match_wake(variant, &wake).is_some(),
                "не распознан вариант {variant}"
            );
        }
    }

    #[test]
    fn barge_matches_only_the_tail() {
        let wake = words(&["джарвис"]);
        assert_eq!(
            match_wake_anywhere("длинный ответ ассистента, джарвис стоп", &wake).as_deref(),
            Some("стоп")
        );
        let early = format!("джарвис {}", "слово ".repeat(20));
        assert_eq!(match_wake_anywhere(&early, &wake), None);
    }

    #[test]
    fn does_not_match_unrelated_speech() {
        let wake = words(&["джарвис"]);
        assert_eq!(match_wake("привет, как дела?", &wake), None);
        assert_eq!(match_wake("это не джарвис", &wake), None);
        assert_eq!(match_wake("джар", &wake), None);
        for unrelated in ["джаз", "жара", "джем", "джаргон", "джара"] {
            assert_eq!(
                match_wake(unrelated, &wake),
                None,
                "ложное срабатывание на {unrelated}"
            );
        }
    }

    #[test]
    fn multiword_phrase() {
        let wake = words(&["эй джарвис"]);
        assert_eq!(
            match_wake("эй джарвис, открой браузер", &wake).as_deref(),
            Some("открой браузер")
        );
        assert_eq!(match_wake("джарвис открой браузер", &wake), None);
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("jarvis", "jarvis"), 0);
        assert_eq!(levenshtein("jarvis", "jervis"), 1);
        assert_eq!(levenshtein("", "abc"), 3);
    }

    #[test]
    fn ignores_thinking_noise_as_command() {
        assert!(is_filler_command("М."));
        assert!(is_filler_command("мм"));
        assert!(is_filler_command("ну"));
        assert!(!is_filler_command("Да."));
        assert!(!is_filler_command("Дальше"));
        assert!(!is_filler_command("Открой папку Проект"));
    }

    #[test]
    fn recognizes_stop_phrases() {
        assert!(super::is_stop_phrase("Стоп."));
        assert!(super::is_stop_phrase("хватит, Джарвис"));
        assert!(super::is_stop_phrase("замолчи пожалуйста"));
        assert!(super::is_stop_phrase("Javier Stop."));
        assert!(super::is_stop_phrase("Джарвис, стоп"));
        assert!(super::is_stop_phrase("Javier stop please"));
        assert!(!super::is_stop_phrase("включи стоп-кран"));
        assert!(!super::is_stop_phrase("не то"));
    }

    #[test]
    fn barge_channel_receives_events() {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = super::BargeHandle {
            rx: Arc::new(Mutex::new(rx)),
            last_metrics: Arc::new(Mutex::new(None)),
        };
        tx.send(super::WakeEvent::Wake).unwrap();
        assert!(matches!(
            handle.recv_timeout(std::time::Duration::from_millis(50)),
            Some(super::WakeEvent::Wake)
        ));
    }
}
