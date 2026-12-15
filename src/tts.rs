use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rodio::Player;
use rodio::source::{SineWave, Source};
use serde_json::Value;

use crate::config::{self, Config, SpeechMode};
use crate::logs;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Set by the rodio stream error callback. The engine polls this and reopens
/// the sink even when Windows changes the default device outside our tool.
type ActivePlayer = Arc<Mutex<Option<Arc<Player>>>>;

static OUTPUT_STREAM_INVALID: AtomicBool = AtomicBool::new(false);
static TTS_VOLUME_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);
static TTS_CONTROL_TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static ACTIVE_PLAYER: Mutex<Option<ActivePlayer>> = Mutex::new(None);

pub fn take_output_stream_invalid() -> bool {
    OUTPUT_STREAM_INVALID.swap(false, Ordering::SeqCst)
}

fn clamp_tts_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

fn store_tts_volume(volume: f32) -> f32 {
    let volume = clamp_tts_volume(volume);
    TTS_VOLUME_BITS.store(volume.to_bits(), Ordering::SeqCst);
    volume
}

pub fn volume() -> f32 {
    f32::from_bits(TTS_VOLUME_BITS.load(Ordering::SeqCst))
}

/// Current assistant speech volume (0.0..=1.0). The engine polls this so a
/// voice command or desktop IPC change reaches the UI even when it bypasses
/// `EngineCommand::SetTtsVolume`.
pub fn global_volume() -> f32 {
    volume()
}

fn apply_active_volume(volume: f32) {
    if let Ok(slot) = ACTIVE_PLAYER.lock()
        && let Some(current) = slot.as_ref()
        && let Ok(player) = current.lock()
        && let Some(player) = player.as_ref()
    {
        player.set_volume(volume);
    }
}

fn send_volume_command(volume: f32) {
    if let Ok(slot) = TTS_CONTROL_TX.lock()
        && let Some(tx) = slot.as_ref()
    {
        let _ = tx.send(Cmd::SetVolume(volume));
    }
}

fn clear_global_handles() {
    if let Ok(mut slot) = TTS_CONTROL_TX.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = ACTIVE_PLAYER.lock() {
        *slot = None;
    }
}

/// Set assistant speech volume without waiting for the playback queue. The
/// global path is used by the voice `audio_output` tool and desktop IPC.
pub fn set_volume(volume: f32) {
    let volume = store_tts_volume(volume);
    apply_active_volume(volume);
    send_volume_command(volume);
}

fn report_sink_error(err: cpal::Error) {
    let text = err.to_string();
    if !text.contains("buffer underrun or overrun") {
        OUTPUT_STREAM_INVALID.store(true, Ordering::SeqCst);
        eprintln!("audio stream error: {text}");
    }
}

fn open_output_sink() -> std::result::Result<rodio::MixerDeviceSink, rodio::DeviceSinkError> {
    if let Ok(builder) = rodio::DeviceSinkBuilder::from_default_device()
        && let Ok(sink) = builder
            .with_error_callback(report_sink_error)
            .open_sink_or_fallback()
    {
        return Ok(sink);
    }
    // Keep rodio's cross-device fallback if the default device is gone.
    rodio::DeviceSinkBuilder::open_default_sink()
}

fn ensure_output_sink(sink: &mut Option<rodio::MixerDeviceSink>) -> bool {
    if sink.is_some() {
        return true;
    }
    match open_output_sink() {
        Ok(mut new_sink) => {
            new_sink.log_on_drop(false);
            *sink = Some(new_sink);
            OUTPUT_STREAM_INVALID.store(false, Ordering::SeqCst);
            true
        }
        Err(err) => {
            eprintln!("audio output error: {err}");
            false
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TtsUtteranceMetric {
    pub engine: String,
    pub synth_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct TtsTurnStats {
    pub engine: Option<String>,
    pub synth_first_ms: Option<u64>,
    pub utterances: Vec<TtsUtteranceMetric>,
    pub first_audio_at: Option<Instant>,
}

/// Bounded capture of a worker's stderr. A reader thread drains the pipe so the
/// child never blocks on a full stderr buffer, and failures can quote the last
/// lines instead of losing them to `Stdio::null()`.
struct StderrTail {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl StderrTail {
    fn spawn(reader: impl std::io::Read + Send + 'static) -> Self {
        const MAX_LINES: usize = 40;
        const MAX_LINE_CHARS: usize = 500;

        let lines = Arc::new(Mutex::new(VecDeque::new()));
        let sink = lines.clone();
        thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                let line: String = line.chars().take(MAX_LINE_CHARS).collect();
                if let Ok(mut buffer) = sink.lock() {
                    if buffer.len() >= MAX_LINES {
                        buffer.pop_front();
                    }
                    buffer.push_back(line);
                }
            }
        });
        Self { lines }
    }

    fn suffix(&self) -> String {
        let Ok(buffer) = self.lines.lock() else {
            return String::new();
        };
        if buffer.is_empty() {
            return String::new();
        }
        format!(
            "\nstderr:\n{}",
            buffer.iter().cloned().collect::<Vec<_>>().join("\n")
        )
    }
}

enum Cmd {
    Speak { text: String, generation: u64 },
    Beep { generation: u64 },
    SetVolume(f32),
    Stop,
    Reset,
    Warmup,
    ReopenOutput,
    Wait(Sender<()>),
}

/// Work handed from the synthesis thread to the playback thread. Keeping them
/// separate means sentence N+1 is already being synthesized while sentence N
/// is still playing, which removes the audible gap between sentences.
enum Play {
    File { path: PathBuf, generation: u64 },
    Beep { generation: u64 },
    SetVolume(f32),
    ReopenOutput,
    Marker(Sender<()>),
}

/// Lets the main thread stop playback from outside the worker and invalidate
/// queued / in-flight utterances. `interrupt()` is non-blocking: it stops the
/// active player, bumps the generation, and lets the worker threads discard
/// stale speech on their own.
#[derive(Clone)]
pub struct TtsHandle {
    tx: Sender<Cmd>,
    current: Arc<Mutex<Option<Arc<Player>>>>,
    stopped: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
}

impl TtsHandle {
    pub fn stop(&self) {
        crate::audio::set_output_level(0.0);
        self.stopped.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
        if let Ok(mut slot) = self.current.lock()
            && let Some(player) = slot.take()
        {
            // Stop the rodio source immediately instead of waiting for the
            // playback thread's 20 ms stale-generation poll.
            player.stop();
        }
    }

    /// Stop the current sentence and make every queued utterance stale.
    pub fn interrupt(&self) {
        crate::audio::set_output_level(0.0);
        self.stop();
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Reset clears the stop flag for the next turn; stale items are
        // rejected by their generation before they can play again.
        let _ = self.tx.send(Cmd::Reset);
    }

    /// Rebuild the rodio default sink after the system output device changes.
    pub fn reopen_output(&self) {
        let _ = self.tx.send(Cmd::ReopenOutput);
    }

    /// Apply assistant speech volume immediately to the active utterance.
    pub fn set_volume(&self, volume: f32) {
        let volume = store_tts_volume(volume);
        apply_active_volume(volume);
        let _ = self.tx.send(Cmd::SetVolume(volume));
    }
}

pub struct Tts {
    tx: Option<Sender<Cmd>>,
    synth_handle: Option<JoinHandle<()>>,
    play_handle: Option<JoinHandle<()>>,
    stop_handle: Option<TtsHandle>,
    generation: Arc<AtomicU64>,
    first_audio: Arc<Mutex<Option<Instant>>>,
    turn_stats: Arc<Mutex<TtsTurnStats>>,
}

impl Tts {
    pub fn spawn(cfg: Config) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        // Bounded queue gives the synthesizer a small lookahead without
        // piling up unbounded audio files after a barge-in.
        let (play_tx, play_rx) = mpsc::sync_channel::<Play>(8);
        let current: Arc<Mutex<Option<Arc<Player>>>> = Arc::new(Mutex::new(None));
        let flag = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let first_audio: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let turn_stats: Arc<Mutex<TtsTurnStats>> = Arc::new(Mutex::new(TtsTurnStats::default()));
        let debug = cfg.debug;
        let tts_log_path = logs::tts_log_path(&cfg);
        let _ = store_tts_volume(cfg.tts_volume);
        if let Ok(mut slot) = TTS_CONTROL_TX.lock() {
            *slot = Some(tx.clone());
        }
        if let Ok(mut slot) = ACTIVE_PLAYER.lock() {
            *slot = Some(current.clone());
        }

        let play_handle = {
            let current = current.clone();
            let flag = flag.clone();
            let generation = generation.clone();
            let first_audio = first_audio.clone();
            let turn_stats = turn_stats.clone();
            thread::spawn(move || {
                playback_loop(
                    play_rx,
                    current,
                    flag,
                    generation,
                    first_audio,
                    turn_stats,
                    debug,
                    tts_log_path,
                )
            })
        };

        let synth_handle = {
            let flag = flag.clone();
            let generation = generation.clone();
            let turn_stats = turn_stats.clone();
            thread::spawn(move || synth_loop(cfg, rx, play_tx, flag, generation, turn_stats))
        };

        Tts {
            tx: Some(tx.clone()),
            synth_handle: Some(synth_handle),
            play_handle: Some(play_handle),
            stop_handle: Some(TtsHandle {
                tx,
                current,
                stopped: flag,
                generation: generation.clone(),
            }),
            generation,
            first_audio,
            turn_stats,
        }
    }

    pub fn handle(&self) -> TtsHandle {
        self.stop_handle
            .as_ref()
            .expect("tts already finished")
            .clone()
    }

    pub fn say(&self, text: &str) {
        let generation = self.generation.load(Ordering::SeqCst);
        self.say_with_generation(text, generation);
    }

    /// Send an utterance tagged with the turn's generation. If a barge-in
    /// bumped the generation in the meantime, synthesis drops it as stale.
    pub fn say_with_generation(&self, text: &str, generation: u64) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Speak {
                text: text.to_string(),
                generation,
            });
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn beep(&self) {
        if let Some(tx) = &self.tx {
            let generation = self.generation.load(Ordering::SeqCst);
            let _ = tx.send(Cmd::Beep { generation });
        }
    }

    pub fn warmup(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Warmup);
        }
    }

    pub fn reset(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Reset);
        }
    }

    /// Rebuild the playback sink after a Windows default-device switch.
    pub fn reopen_output(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::ReopenOutput);
        }
    }

    /// Apply assistant speech volume immediately to the active utterance.
    pub fn set_volume(&self, volume: f32) {
        let volume = store_tts_volume(volume);
        apply_active_volume(volume);
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::SetVolume(volume));
        }
    }

    /// Stop playback and invalidate every queued/in-flight utterance without
    /// waiting for synthesis to drain.
    pub fn interrupt(&self) {
        if let Some(handle) = &self.stop_handle {
            handle.interrupt();
        }
    }

    /// Timestamp when the first sentence of the current turn actually started
    /// playing. `take` clears it so the next turn starts fresh.
    pub fn take_first_audio(&self) -> Option<Instant> {
        self.first_audio
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Clear per-turn synthesis metrics before a new turn starts.
    pub fn reset_turn_stats(&self) {
        if let Ok(mut stats) = self.turn_stats.lock() {
            *stats = TtsTurnStats::default();
        }
        let _ = self.take_first_audio();
    }

    /// Take per-turn synthesis/playback metrics, including the real first
    /// playback timestamp recorded by the playback thread.
    pub fn take_turn_stats(&self) -> TtsTurnStats {
        let first_audio_at = self.take_first_audio();
        let mut stats = self
            .turn_stats
            .lock()
            .map(|mut stats| std::mem::take(&mut *stats))
            .unwrap_or_default();
        stats.first_audio_at = first_audio_at;
        stats
    }

    /// Block until every queued sentence has been played (or stopped).
    pub fn wait_idle(&self) {
        let (tx, rx) = mpsc::channel();
        if let Some(sender) = &self.tx {
            if sender.send(Cmd::Wait(tx)).is_ok() {
                let _ = rx.recv();
            }
        }
    }

    pub fn finish(mut self) {
        // Drop the static sender clone first, otherwise `synth_loop` never
        // observes a disconnected channel and `join()` below would hang.
        clear_global_handles();
        drop(self.tx.take());
        drop(self.stop_handle.take());
        if let Some(handle) = self.synth_handle.take() {
            let _ = handle.join();
        }
        // The synthesis thread owns the playback sender: joining it first
        // closes the playback channel so the playback thread can exit.
        if let Some(handle) = self.play_handle.take() {
            let _ = handle.join();
        }
    }
}

fn utterance_is_stale(generation: u64, current: &AtomicU64, stopped: bool) -> bool {
    stopped || generation != current.load(Ordering::SeqCst)
}

fn synth_loop(
    cfg: Config,
    rx: Receiver<Cmd>,
    play_tx: SyncSender<Play>,
    flag: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    turn_stats: Arc<Mutex<TtsTurnStats>>,
) {
    let mut engine = cfg.tts_engine.clone();
    let mut silero: Option<SileroWorker> = None;
    let mut supertonic: Option<SupertonicWorker> = None;
    let mut index = 0usize;

    for cmd in rx {
        match cmd {
            Cmd::Stop => {
                flag.store(true, Ordering::SeqCst);
            }
            Cmd::Reset => {
                flag.store(false, Ordering::SeqCst);
            }
            Cmd::ReopenOutput => {
                if play_tx.send(Play::ReopenOutput).is_err() {
                    break;
                }
            }
            Cmd::SetVolume(volume) => {
                if play_tx.send(Play::SetVolume(volume)).is_err() {
                    break;
                }
            }
            Cmd::Warmup => {
                let warmup_started = Instant::now();
                if cfg.tts_mode == SpeechMode::Api {
                    if cfg.debug {
                        eprintln!(
                            "[{}] [tts] warmup api provider={} model={}",
                            config::log_timestamp(),
                            cfg.tts_api_provider,
                            cfg.tts_api_model
                        );
                    }
                    logs::write_tts(
                        &cfg,
                        &format!(
                            "warmup mode=api provider={} model={} duration_ms={}",
                            cfg.tts_api_provider,
                            cfg.tts_api_model,
                            warmup_started.elapsed().as_millis()
                        ),
                    );
                    continue;
                }
                if engine == "supertonic" {
                    ensure_supertonic(&cfg, &mut supertonic, &mut engine);
                }
                if engine == "silero" {
                    ensure_silero(&cfg, &mut silero, &mut engine);
                }
                // The persistent Silero/Supertonic workers are much slower on
                // their first request (graph warmup). Synthesize a throwaway
                // line now so the first real answer starts without the spike.
                if engine == "supertonic" || engine == "silero" {
                    match synthesize(
                        &cfg,
                        &engine,
                        &mut silero,
                        &mut supertonic,
                        "Проверка голоса.",
                        index,
                    ) {
                        Ok(output) => {
                            let _ = std::fs::remove_file(output.path);
                        }
                        Err(err) => eprintln!("tts warmup: {err}"),
                    }
                    index += 1;
                }
                let warmup_ms = warmup_started.elapsed().as_millis();
                if cfg.debug {
                    eprintln!(
                        "[{}] [tts] warmup engine={engine} tts_warmup_ms={warmup_ms}ms",
                        config::log_timestamp()
                    );
                }
                logs::write_tts(
                    &cfg,
                    &format!("warmup mode=local engine={engine} duration_ms={warmup_ms}"),
                );
            }
            Cmd::Beep {
                generation: utterance,
            } => {
                if utterance_is_stale(utterance, &generation, flag.load(Ordering::SeqCst)) {
                    continue;
                }
                if play_tx
                    .send(Play::Beep {
                        generation: utterance,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Cmd::Wait(ack) => {
                if let Err(err) = play_tx.send(Play::Marker(ack)) {
                    // Playback is gone; release the waiter instead of hanging.
                    if let Play::Marker(ack) = err.0 {
                        let _ = ack.send(());
                    }
                    break;
                }
            }
            Cmd::Speak {
                text,
                generation: utterance,
            } => {
                if utterance_is_stale(utterance, &generation, flag.load(Ordering::SeqCst)) {
                    continue;
                }
                let text = sanitize_for_speech(&text);
                if text.is_empty() {
                    continue;
                }
                let synth_started = Instant::now();
                match synthesize(&cfg, &engine, &mut silero, &mut supertonic, &text, index) {
                    Ok(output) => {
                        let synth_ms = synth_started.elapsed().as_millis() as u64;
                        if let Ok(mut stats) = turn_stats.lock() {
                            if stats.engine.is_none() {
                                stats.engine = Some(output.engine.clone());
                            }
                            if stats.synth_first_ms.is_none() {
                                stats.synth_first_ms = Some(synth_ms);
                            }
                            stats.utterances.push(TtsUtteranceMetric {
                                engine: output.engine.clone(),
                                synth_ms,
                            });
                        }
                        if cfg.debug {
                            eprintln!(
                                "[{}] [tts] synth #{} engine={} synth_ms={}ms chars={}",
                                config::log_timestamp(),
                                index + 1,
                                output.engine,
                                synth_ms,
                                text.chars().count()
                            );
                        }
                        logs::write_tts(
                            &cfg,
                            &format!(
                                "synth sentence={} engine={} synth_ms={} chars={} generation={}",
                                index + 1,
                                output.engine,
                                synth_ms,
                                text.chars().count(),
                                utterance
                            ),
                        );
                        if utterance_is_stale(utterance, &generation, flag.load(Ordering::SeqCst)) {
                            let _ = std::fs::remove_file(&output.path);
                        } else if let Err(err) = play_tx.send(Play::File {
                            path: output.path,
                            generation: utterance,
                        }) {
                            // Drop the file if playback has already stopped.
                            if let Play::File { path, .. } = err.0 {
                                let _ = std::fs::remove_file(path);
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("tts error: {err}");
                        logs::write_tts(
                            &cfg,
                            &format!(
                                "synth sentence={} engine={} result=error generation={} error={:?}",
                                index + 1,
                                engine,
                                utterance,
                                err.to_string().lines().next().unwrap_or("error")
                            ),
                        );
                    }
                }
                index += 1;
            }
        }
    }
}

/// Lightweight source tap: computes a peak envelope without allocating or
/// locking inside the audio callback. The UI reads the atomic through the
/// engine ticker.
struct LevelTap<S> {
    inner: S,
    peak: f32,
    samples: u16,
}

impl<S> LevelTap<S> {
    fn new(inner: S) -> Self {
        Self {
            inner,
            peak: 0.0,
            samples: 0,
        }
    }
}

impl<S: Source<Item = f32>> Iterator for LevelTap<S> {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let Some(sample) = self.inner.next() else {
            crate::audio::set_output_level(0.0);
            return None;
        };
        let amplitude = sample.abs();
        if amplitude.is_finite() && amplitude > self.peak {
            self.peak = amplitude;
        }
        self.samples = self.samples.saturating_add(1);
        if self.samples >= 64 {
            let level = if self.peak < 0.0005 {
                0.0
            } else {
                self.peak.min(1.0)
            };
            crate::audio::set_output_level(level);
            self.peak = 0.0;
            self.samples = 0;
        }
        Some(sample)
    }
}

impl<S: Source<Item = f32>> Source for LevelTap<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

fn playback_loop(
    rx: Receiver<Play>,
    current: Arc<Mutex<Option<Arc<Player>>>>,
    flag: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    first_audio: Arc<Mutex<Option<Instant>>>,
    turn_stats: Arc<Mutex<TtsTurnStats>>,
    debug: bool,
    tts_log_path: PathBuf,
) {
    let mut sink = None;
    let _ = ensure_output_sink(&mut sink);

    for item in rx {
        match item {
            Play::SetVolume(volume) => {
                // The sender already stored this value globally; applying it
                // directly avoids a stale queued value overwriting a newer one.
                apply_active_volume(volume);
            }
            Play::ReopenOutput => {
                crate::audio::set_output_level(0.0);
                if let Ok(mut slot) = current.lock()
                    && let Some(player) = slot.take()
                {
                    player.stop();
                }
                drop(sink.take());
                if ensure_output_sink(&mut sink) {
                    OUTPUT_STREAM_INVALID.store(false, Ordering::SeqCst);
                    eprintln!("[{}] [tts] output device reopened", config::log_timestamp());
                    logs::append_tts_at(&tts_log_path, "output device reopened");
                }
            }
            Play::File {
                path,
                generation: utterance,
            } => {
                if utterance_is_stale(utterance, &generation, flag.load(Ordering::SeqCst)) {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if sink.is_none() && !ensure_output_sink(&mut sink) {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                let Some(sink) = sink.as_ref() else {
                    let _ = std::fs::remove_file(&path);
                    continue;
                };
                if let Ok(file) = File::open(&path) {
                    if let Ok(decoder) = rodio::Decoder::new(BufReader::new(file)) {
                        let player = Player::connect_new(sink.mixer());
                        let mut applied_volume = volume();
                        player.set_volume(applied_volume);
                        player.append(LevelTap::new(decoder));
                        let player = Arc::new(player);
                        let started_at = Instant::now();
                        if let Ok(mut slot) = first_audio.lock()
                            && slot.is_none()
                        {
                            *slot = Some(started_at);
                        }
                        if let Ok(mut stats) = turn_stats.lock()
                            && stats.first_audio_at.is_none()
                        {
                            stats.first_audio_at = Some(started_at);
                        }
                        if debug {
                            eprintln!(
                                "[{}] [tts] play start: {}",
                                config::log_timestamp(),
                                path.display()
                            );
                        }
                        logs::append_tts_at(
                            &tts_log_path,
                            &format!("play_start generation={utterance}"),
                        );
                        if let Ok(mut slot) = current.lock() {
                            *slot = Some(player.clone());
                        }
                        let mut completed = true;
                        while !player.empty() {
                            if utterance_is_stale(
                                utterance,
                                &generation,
                                flag.load(Ordering::SeqCst),
                            ) {
                                completed = false;
                                break;
                            }
                            let target = volume();
                            if (target - applied_volume).abs() > 0.001 {
                                player.set_volume(target);
                                applied_volume = target;
                            }
                            thread::sleep(Duration::from_millis(20));
                        }
                        logs::append_tts_at(
                            &tts_log_path,
                            &format!(
                                "play_end generation={utterance} playback_ms={} interrupted={}",
                                started_at.elapsed().as_millis(),
                                !completed
                            ),
                        );
                        drop(player);
                        crate::audio::set_output_level(0.0);
                        if let Ok(mut slot) = current.lock() {
                            slot.take();
                        }
                    }
                }
                let _ = std::fs::remove_file(&path);
            }
            Play::Beep {
                generation: utterance,
            } => {
                // Wake acknowledgement: a short tone is faster than
                // synthesizing speech and cannot be mistaken for a spoken
                // command.
                if utterance_is_stale(utterance, &generation, flag.load(Ordering::SeqCst)) {
                    continue;
                }
                if sink.is_none() && !ensure_output_sink(&mut sink) {
                    continue;
                }
                let Some(sink) = sink.as_ref() else {
                    continue;
                };
                let player = Player::connect_new(sink.mixer());
                player.set_volume(volume());
                player.append(
                    SineWave::new(880.0)
                        .take_duration(Duration::from_millis(110))
                        .amplify(0.12),
                );
                player.sleep_until_end();
                crate::audio::set_output_level(0.0);
            }
            Play::Marker(ack) => {
                let _ = ack.send(());
            }
        }
    }
    crate::audio::set_output_level(0.0);
}

fn ensure_silero(cfg: &Config, slot: &mut Option<SileroWorker>, engine: &mut String) {
    if slot.is_some() {
        return;
    }
    match SileroWorker::start(cfg) {
        Ok(worker) => {
            *slot = Some(worker);
            if let Err(err) = crate::models::mark_runtime_installed("silero") {
                eprintln!("tts: silero marker: {err}");
            }
        }
        Err(err) => {
            eprintln!("silero недоступен ({err}), переключаюсь на Piper");
            *engine = "piper".to_string();
        }
    }
}

fn ensure_supertonic(cfg: &Config, slot: &mut Option<SupertonicWorker>, engine: &mut String) {
    if slot.is_some() {
        return;
    }
    match SupertonicWorker::start(cfg) {
        Ok(worker) => {
            *slot = Some(worker);
            if let Err(err) = crate::models::mark_runtime_installed("supertonic") {
                eprintln!("tts: supertonic marker: {err}");
            }
            eprintln!("tts: supertonic {} ready", cfg.supertonic_voice);
        }
        Err(err) => {
            eprintln!("supertonic недоступен ({err}), переключаюсь на Silero");
            *engine = "silero".to_string();
        }
    }
}

/// Strip Markdown and URL clutter before synthesis. Piper has no Python
/// normalization pass, so this runs in pure Rust for every engine.
fn sanitize_for_speech(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    for line in text.lines() {
        let mut line = line.trim_start();
        while let Some(rest) = line.strip_prefix('#') {
            line = rest.trim_start();
        }
        if let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        }
        for marker in ["- ", "* ", "+ "] {
            if let Some(rest) = line.strip_prefix(marker) {
                line = rest;
                break;
            }
        }
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && line[digits..].starts_with(". ") {
            line = &line[digits + 2..];
        }
        cleaned.push_str(line);
        cleaned.push(' ');
    }

    let cleaned = cleaned
        .replace("**", " ")
        .replace("__", " ")
        .replace('`', "");
    let cleaned: String = cleaned
        .chars()
        .map(|ch| match ch {
            '*' | '[' | ']' | '(' | ')' => ' ',
            _ => ch,
        })
        .collect();

    let mut words = Vec::new();
    for word in cleaned.split_whitespace() {
        let word = shorten_url(word);
        if word.chars().any(|ch| ch.is_alphanumeric()) {
            words.push(word);
        }
    }
    words.join(" ")
}

/// Replace `https://host/path?query` with just `host` for speech.
fn shorten_url(word: &str) -> String {
    let lower = word.to_ascii_lowercase();
    let Some(start) = lower.find("https://").or_else(|| lower.find("http://")) else {
        return word.to_string();
    };

    let (prefix, url) = word.split_at(start);
    let scheme_end = url.find("://").map(|index| index + 3).unwrap_or(0);
    let authority = url[scheme_end..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let host = host.trim_start_matches("www.");
    let host = host.trim_end_matches(|ch: char| {
        matches!(
            ch,
            ')' | ']' | '}' | ',' | '.' | ';' | ':' | '!' | '?' | '"' | '\''
        )
    });

    if host.is_empty() {
        prefix.trim_end().to_string()
    } else {
        format!("{}{}", prefix.trim_end(), host)
    }
}

/// True when the phrase has Latin letters and no Cyrillic at all.
fn is_pure_latin(text: &str) -> bool {
    let mut has_latin = false;
    for ch in text.chars() {
        if ch.is_alphabetic() {
            if ch.is_ascii_alphabetic() {
                has_latin = true;
            } else {
                return false;
            }
        }
    }
    has_latin
}

#[derive(Debug, Clone)]
struct SynthOutput {
    path: PathBuf,
    engine: String,
}

fn synthesize(
    cfg: &Config,
    engine: &str,
    silero: &mut Option<SileroWorker>,
    supertonic: &mut Option<SupertonicWorker>,
    text: &str,
    index: usize,
) -> Result<SynthOutput> {
    let path = cfg
        .temp_dir
        .join(format!("tts_{}_{index}.wav", std::process::id()));
    let mut active = engine.to_string();

    if cfg.tts_mode == SpeechMode::Api {
        let label = synthesize_api(cfg, text, &path)?;
        return Ok(SynthOutput {
            path,
            engine: label,
        });
    }

    if active == "supertonic" {
        ensure_supertonic(cfg, supertonic, &mut active);
        let failed = if let Some(worker) = supertonic.as_mut() {
            match worker.synth(cfg, text, &path) {
                Ok(()) => {
                    return Ok(SynthOutput {
                        path,
                        engine: "supertonic".to_string(),
                    });
                }
                Err(err) => {
                    eprintln!("supertonic: {err}; fallback to Silero");
                    true
                }
            }
        } else {
            false
        };
        if failed {
            *supertonic = None;
            active = "silero".to_string();
        }
    }

    // Pure English goes to Piper's English voice: Silero v3_en sounds hoarse
    // and unintelligible. Mixed RU/EN sentences stay on Silero, where Latin
    // is transliterated to Cyrillic. Supertonic handles English natively.
    if active != "supertonic" && is_pure_latin(text) && cfg.piper_voice_en.exists() {
        synthesize_piper(cfg, &cfg.piper_voice_en, text, &path, "1.0", "0.15")?;
        return Ok(SynthOutput {
            path,
            engine: "piper".to_string(),
        });
    }

    if active == "silero" {
        ensure_silero(cfg, silero, &mut active);
        if let Some(worker) = silero.as_mut() {
            match worker.synth(text, &path) {
                Ok(()) => {
                    return Ok(SynthOutput {
                        path,
                        engine: "silero".to_string(),
                    });
                }
                Err(err) => eprintln!("silero: {err}; fallback to Piper"),
            }
        }
    }

    synthesize_piper(
        cfg,
        &cfg.piper_voice,
        text,
        &path,
        &cfg.piper_length,
        &cfg.piper_silence,
    )?;
    Ok(SynthOutput {
        path,
        engine: "piper".to_string(),
    })
}

fn openai_speech_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/audio/speech") {
        base.to_string()
    } else if base.ends_with("/v1") || base.ends_with("/openai") {
        format!("{base}/audio/speech")
    } else {
        format!("{base}/v1/audio/speech")
    }
}

fn elevenlabs_speech_url(base: &str, voice: &str) -> String {
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    let voice = voice.trim().trim_matches('/');
    let voice = if voice.is_empty() {
        "21m00Tcm4TlvDq8ikWAM"
    } else {
        voice
    };
    format!("{base}/v1/text-to-speech/{voice}?output_format=pcm_44100")
}

fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

fn synthesize_api(cfg: &Config, text: &str, path: &Path) -> Result<String> {
    let client = http_client();
    let provider = cfg.tts_api_provider.trim().to_lowercase();
    if provider == "elevenlabs" {
        let url = elevenlabs_speech_url(&cfg.tts_api_base_url, &cfg.tts_api_voice);
        let body = serde_json::json!({
            "text": text,
            "model_id": cfg.tts_api_model,
        });
        let mut request = client.post(&url).json(&body);
        if !cfg.tts_api_key.trim().is_empty() {
            request = request.header("xi-api-key", cfg.tts_api_key.trim());
        }
        let response = request
            .send()
            .with_context(|| format!("ElevenLabs TTS {url}"))?;
        let status = response.status();
        let bytes = response.bytes().unwrap_or_default();
        if !status.is_success() {
            bail!(
                "ElevenLabs HTTP {status}: {}",
                String::from_utf8_lossy(&bytes)
                    .chars()
                    .take(300)
                    .collect::<String>()
            );
        }
        write_pcm16_wav(path, &bytes, 44_100)?;
        return Ok("elevenlabs".to_string());
    }

    let url = openai_speech_url(&cfg.tts_api_base_url);
    let body = serde_json::json!({
        "model": cfg.tts_api_model,
        "input": text,
        "voice": cfg.tts_api_voice,
        "response_format": "wav",
    });
    let mut request = client.post(&url).json(&body);
    if !cfg.tts_api_key.trim().is_empty() {
        request = request.bearer_auth(cfg.tts_api_key.trim());
    }
    let response = request.send().with_context(|| format!("TTS API {url}"))?;
    let status = response.status();
    let bytes = response.bytes().unwrap_or_default();
    if !status.is_success() {
        bail!(
            "TTS API HTTP {status}: {}",
            String::from_utf8_lossy(&bytes)
                .chars()
                .take(300)
                .collect::<String>()
        );
    }
    std::fs::write(path, &bytes).with_context(|| format!("write {}", path.display()))?;
    Ok(if provider == "custom" {
        "custom".to_string()
    } else {
        "openai".to_string()
    })
}

fn write_pcm16_wav(path: &Path, pcm: &[u8], sample_rate: u32) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .with_context(|| format!("create {}", path.display()))?;
    for pair in pcm.chunks_exact(2) {
        let sample = i16::from_le_bytes([pair[0], pair[1]]);
        writer.write_sample(sample)?;
    }
    writer.finalize()?;
    Ok(())
}

fn synthesize_piper(
    cfg: &Config,
    voice: &Path,
    text: &str,
    path: &Path,
    length_scale: &str,
    sentence_silence: &str,
) -> Result<()> {
    let mut command = Command::new(&cfg.piper_bin);
    command
        .arg("--model")
        .arg(voice)
        .arg("--output_file")
        .arg(path)
        .arg("--length_scale")
        .arg(length_scale)
        .arg("--sentence_silence")
        .arg(sentence_silence)
        .current_dir(
            cfg.piper_bin
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".")),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command.spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        if stderr.is_empty() {
            bail!("piper exited with {}", output.status);
        }
        bail!("piper exited with {}: {stderr}", output.status);
    }
    Ok(())
}

struct SileroWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: StderrTail,
}

impl SileroWorker {
    fn start(cfg: &Config) -> Result<Self> {
        let mut command = Command::new(&cfg.silero_python);
        command
            .arg(&cfg.silero_script)
            .arg(&cfg.silero_speaker)
            .arg("48000")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env("TORCH_HOME", crate::models::tts_root().join("silero"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        let mut child = command.spawn().with_context(|| {
            format!(
                "failed to start {} (создай venv: python -m venv silero-venv)",
                cfg.silero_python.display()
            )
        })?;

        let stdin = child.stdin.take().context("silero stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("silero stdout")?);
        let stderr = StderrTail::spawn(child.stderr.take().context("silero stderr")?);
        let mut worker = SileroWorker {
            child,
            stdin,
            stdout,
            stderr,
        };

        let mut line = String::new();
        worker
            .stdout
            .read_line(&mut line)
            .with_context(|| format!("silero handshake read{}", worker.stderr.suffix()))?;
        if line.trim().is_empty() {
            bail!(
                "silero worker exited during handshake{}",
                worker.stderr.suffix()
            );
        }
        let value: Value = serde_json::from_str(line.trim()).with_context(|| {
            format!(
                "silero handshake (got {:?}){}",
                line.trim(),
                worker.stderr.suffix()
            )
        })?;
        if !value["ready"].as_bool().unwrap_or(false) {
            bail!(
                "silero worker did not start: {}{}",
                value["error"].as_str().unwrap_or("no ready flag"),
                worker.stderr.suffix()
            );
        }
        Ok(worker)
    }

    fn synth(&mut self, text: &str, out: &Path) -> Result<()> {
        let request = serde_json::json!({
            "text": text,
            "out": out.to_string_lossy(),
        });
        writeln!(self.stdin, "{request}")?;
        self.stdin.flush()?;

        let mut line = String::new();
        self.stdout
            .read_line(&mut line)
            .with_context(|| format!("silero reply read{}", self.stderr.suffix()))?;
        if line.trim().is_empty() {
            bail!(
                "silero worker exited during synthesis{}",
                self.stderr.suffix()
            );
        }
        let value: Value = serde_json::from_str(line.trim())
            .with_context(|| format!("silero reply{}", self.stderr.suffix()))?;
        if value["ok"].as_bool().unwrap_or(false) {
            Ok(())
        } else {
            bail!(
                "silero: {}{}",
                value["error"].as_str().unwrap_or("unknown"),
                self.stderr.suffix()
            )
        }
    }
}

impl Drop for SileroWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

struct SupertonicWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: StderrTail,
}

impl SupertonicWorker {
    fn start(cfg: &Config) -> Result<Self> {
        let cache = crate::models::tts_root().join("supertonic");
        let mut command = Command::new(&cfg.supertonic_python);
        command
            .arg(&cfg.supertonic_script)
            .arg(&cfg.supertonic_voice)
            .arg(&cfg.supertonic_lang)
            .arg(&cfg.supertonic_speed)
            .arg(&cfg.supertonic_steps)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env("HF_HOME", &cache)
            .env("HF_HUB_CACHE", cache.join("hub"))
            .env("XDG_CACHE_HOME", &cache)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(parent) = cfg.supertonic_script.parent() {
            command.current_dir(parent);
        }
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        let mut child = command.spawn().with_context(|| {
            format!(
                "failed to start {} (создай venv: python -m venv supertonic-venv)",
                cfg.supertonic_python.display()
            )
        })?;

        let stdin = child.stdin.take().context("supertonic stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("supertonic stdout")?);
        let stderr = StderrTail::spawn(child.stderr.take().context("supertonic stderr")?);
        let mut worker = SupertonicWorker {
            child,
            stdin,
            stdout,
            stderr,
        };

        let mut line = String::new();
        worker
            .stdout
            .read_line(&mut line)
            .with_context(|| format!("supertonic handshake read{}", worker.stderr.suffix()))?;
        if line.trim().is_empty() {
            bail!(
                "supertonic worker exited during handshake{}",
                worker.stderr.suffix()
            );
        }
        let value: Value = serde_json::from_str(line.trim()).with_context(|| {
            format!(
                "supertonic handshake (got {:?}){}",
                line.trim(),
                worker.stderr.suffix()
            )
        })?;
        if !value["ready"].as_bool().unwrap_or(false) {
            bail!(
                "supertonic worker did not start: {}{}",
                value["error"].as_str().unwrap_or("no ready flag"),
                worker.stderr.suffix()
            );
        }
        Ok(worker)
    }

    fn synth(&mut self, cfg: &Config, text: &str, out: &Path) -> Result<()> {
        let request = serde_json::json!({
            "text": text,
            "out": out.to_string_lossy(),
            "lang": cfg.supertonic_lang,
        });
        writeln!(self.stdin, "{request}")?;
        self.stdin.flush()?;

        let mut line = String::new();
        self.stdout
            .read_line(&mut line)
            .with_context(|| format!("supertonic reply read{}", self.stderr.suffix()))?;
        if line.trim().is_empty() {
            bail!(
                "supertonic worker exited during synthesis{}",
                self.stderr.suffix()
            );
        }
        let value: Value = serde_json::from_str(line.trim())
            .with_context(|| format!("supertonic reply{}", self.stderr.suffix()))?;
        if value["ok"].as_bool().unwrap_or(false) {
            Ok(())
        } else {
            bail!(
                "supertonic: {}{}",
                value["error"].as_str().unwrap_or("unknown"),
                self.stderr.suffix()
            )
        }
    }
}

impl Drop for SupertonicWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Cmd, SupertonicWorker, TtsHandle, clamp_tts_volume, elevenlabs_speech_url,
        openai_speech_url, sanitize_for_speech, utterance_is_stale, write_pcm16_wav,
    };
    use crate::config::Config;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn api_tts_urls_normalize_standard_and_custom_bases() {
        assert_eq!(
            openai_speech_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/audio/speech"
        );
        assert_eq!(
            openai_speech_url("https://tts.example/audio/speech"),
            "https://tts.example/audio/speech"
        );
        assert_eq!(
            elevenlabs_speech_url("https://api.elevenlabs.io", "voice-id"),
            "https://api.elevenlabs.io/v1/text-to-speech/voice-id?output_format=pcm_44100"
        );
        assert_eq!(
            elevenlabs_speech_url("https://api.elevenlabs.io/v1/", "voice-id"),
            "https://api.elevenlabs.io/v1/text-to-speech/voice-id?output_format=pcm_44100"
        );
    }

    #[test]
    fn elevenlabs_pcm_is_wrapped_into_a_playable_wav() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-tts-wav-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("voice.wav");
        let pcm = [0u8, 1, 0u8, 2, 255, 255];
        write_pcm16_wav(&path, &pcm, 44_100).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert!(bytes.len() > pcm.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn test_handle() -> (
        TtsHandle,
        std::sync::mpsc::Receiver<Cmd>,
        Arc<AtomicU64>,
        Arc<AtomicBool>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let handle = TtsHandle {
            tx,
            current: Arc::new(Mutex::new(None)),
            stopped: stopped.clone(),
            generation: generation.clone(),
        };
        (handle, rx, generation, stopped)
    }

    #[test]
    fn clamps_tts_volume_to_supported_range() {
        assert_eq!(clamp_tts_volume(-0.5), 0.0);
        assert_eq!(clamp_tts_volume(0.42), 0.42);
        assert_eq!(clamp_tts_volume(1.5), 1.0);
        assert_eq!(clamp_tts_volume(f32::NAN), 1.0);
    }

    #[test]
    fn sanitizes_markdown_and_urls_for_speech() {
        assert_eq!(
            sanitize_for_speech("Проверка **Markdown** и https://example.com/some/long?query=123"),
            "Проверка Markdown и example.com"
        );
        assert_eq!(
            sanitize_for_speech("# Заголовок\n- `код` и *курсив*"),
            "Заголовок код и курсив"
        );
        assert_eq!(
            sanitize_for_speech("Смотри [сайт](https://example.com/a?b=1)."),
            "Смотри сайт example.com"
        );
        assert_eq!(
            sanitize_for_speech("  много   пробелов  "),
            "много пробелов"
        );
    }

    #[test]
    fn interrupt_invalidates_queued_generations() {
        let (handle, rx, generation, stopped) = test_handle();
        handle.interrupt();

        assert!(stopped.load(Ordering::SeqCst));
        assert_eq!(generation.load(Ordering::SeqCst), 1);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reset)));

        assert!(utterance_is_stale(0, &generation, false));
        assert!(!utterance_is_stale(1, &generation, false));
        assert!(utterance_is_stale(1, &generation, true));
    }

    /// Manual smoke test: `cargo test --release supertonic_worker_smoke -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn supertonic_worker_smoke() {
        let env_file = crate::config::resolve_runtime_path(".env");
        let _ = dotenvy::from_path(env_file);
        let cfg = Config::from_env().unwrap();
        let mut worker = SupertonicWorker::start(&cfg).unwrap();
        let out = cfg.temp_dir.join("supertonic_smoke.wav");
        worker
            .synth(
                &cfg,
                "Здорово! Это Джарвис. Проверка синтеза Супертоника.",
                &out,
            )
            .unwrap();
        assert!(std::fs::metadata(&out).unwrap().len() > 10_000);
        let _ = std::fs::remove_file(out);
    }

    #[test]
    #[ignore]
    fn supertonic_engine_routes() {
        let env_file = crate::config::resolve_runtime_path(".env");
        let _ = dotenvy::from_path(env_file);
        let cfg = Config::from_env().unwrap();
        let mut silero = None;
        let mut supertonic = None;
        let output = super::synthesize(
            &cfg,
            "supertonic",
            &mut silero,
            &mut supertonic,
            "По сути, всё работает. Только порт поменяй.",
            999,
        )
        .unwrap();
        assert_eq!(output.engine, "supertonic");
        assert!(std::fs::metadata(&output.path).unwrap().len() > 10_000);
        let _ = std::fs::remove_file(output.path);
    }
}
