//! Headless assistant runtime.
//!
//! `JarvisEngine` owns the voice loop, LLM/tool turns, TTS, reminders and media
//! state. Frontends communicate through [`EngineCommand`] and subscribe to
//! [`EngineEvent`] over a Tokio broadcast channel.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::audio;
use crate::config::{BargeMode, Config, PersonalitySettings, Scenario, Settings};
use crate::llm::{self, LlmRoundMetrics, LlmTurnMetrics, ToolCallMetrics, TurnCallbacks};
use crate::memory::{self, MemoryStore};
use crate::tools::SourceLink;
use crate::tts::{Tts, TtsHandle, TtsUtteranceMetric};
use crate::wake::{WakeEvent, WakeHandle, WakeMetrics};
use crate::{mcp, stt, windows_media};

pub const EVENT_CHANNEL_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AssistantState {
    #[default]
    Idle,
    Listening,
    Thinking,
    Speaking,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSource {
    #[default]
    Voice,
    Text,
}

/// LLM-only timing breakdown persisted with an assistant chat entry. STT/TTS
/// timings stay in logs and are intentionally not part of chat metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LlmToolTiming {
    pub name: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LlmRoundTiming {
    pub round: usize,
    /// Time to first streamed token/tool call (model wait before output).
    pub wait_ms: u64,
    /// Time spent generating after the first token.
    pub generation_ms: u64,
    pub total_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_sentence_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<LlmToolTiming>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LlmTiming {
    pub total_ms: u64,
    pub tools_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rounds: Vec<LlmRoundTiming>,
}

/// Structured latency profile for one assistant turn. Frontends can log or
/// render this without re-deriving timings from the console output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TurnMetrics {
    pub origin: TranscriptSource,
    pub vad_speech_ms: u64,
    pub vad_tail_ms: u64,
    pub stt_engine: String,
    pub stt_ms: u64,
    pub aliases_ms: u64,
    pub prompt_memory_ms: u64,
    pub llm_rounds: Vec<LlmRoundMetrics>,
    pub tools: Vec<ToolCallMetrics>,
    pub tts_engine: Option<String>,
    pub tts_synth_first_ms: Option<u64>,
    pub tts_utterances: Vec<TtsUtteranceMetric>,
    pub first_audio_from_turn_ms: Option<u64>,
    pub tts_playback_lag_ms: Option<u64>,
    pub total_ms: u64,
    pub voice_e2e_ms: Option<u64>,
}

impl TurnMetrics {
    pub fn perf_line(&self) -> String {
        let origin = match self.origin {
            TranscriptSource::Voice => "voice",
            TranscriptSource::Text => "text",
        };
        let mut line = format!(
            "[{}] [perf] {origin} total={}ms",
            crate::config::log_timestamp(),
            self.total_ms
        );
        if let Some(first) = self.first_audio_from_turn_ms {
            line.push_str(&format!(" first_audio={first}ms"));
        }
        if let Some(e2e) = self.voice_e2e_ms {
            line.push_str(&format!(" voice_e2e={e2e}ms"));
        }
        if self.origin == TranscriptSource::Voice {
            line.push_str(&format!(
                " | vad speech={}ms tail={}ms | stt {} stt={}ms aliases={}ms",
                self.vad_speech_ms,
                self.vad_tail_ms,
                if self.stt_engine.is_empty() {
                    "?"
                } else {
                    &self.stt_engine
                },
                self.stt_ms,
                self.aliases_ms
            ));
        }
        if self.prompt_memory_ms > 0 {
            line.push_str(&format!(
                " | setup prompt_memory={}ms",
                self.prompt_memory_ms
            ));
        }
        if !self.llm_rounds.is_empty() {
            let rounds = self
                .llm_rounds
                .iter()
                .map(|round| {
                    format!(
                        "r{}(ttft={}ms, first={}, total={}ms)",
                        round.round,
                        round.ttft_ms,
                        round
                            .first_sentence_ms
                            .map(|ms| format!("{ms}ms"))
                            .unwrap_or_else(|| "-".to_string()),
                        round.total_ms
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            line.push_str(&format!(" | llm {rounds}"));
        }
        if !self.tools.is_empty() {
            let tools = self
                .tools
                .iter()
                .map(|tool| match (tool.capture_ms, tool.vision_http_ms) {
                    (Some(capture), Some(http)) => format!(
                        "{}={}ms(capture={}ms, vision_http={}ms)",
                        tool.name, tool.duration_ms, capture, http
                    ),
                    _ => format!("{}={}ms", tool.name, tool.duration_ms),
                })
                .collect::<Vec<_>>()
                .join(" ");
            line.push_str(&format!(" | tools {tools}"));
        }
        if let Some(engine) = &self.tts_engine {
            line.push_str(&format!(" | tts {engine}"));
            if let Some(synth) = self.tts_synth_first_ms {
                line.push_str(&format!(" synth_first={synth}ms"));
            }
            if let Some(lag) = self.tts_playback_lag_ms {
                line.push_str(&format!(" playback_lag={lag}ms"));
            }
            if !self.tts_utterances.is_empty() {
                let per_sentence = self
                    .tts_utterances
                    .iter()
                    .map(|utterance| format!("{}/{}ms", utterance.engine, utterance.synth_ms))
                    .collect::<Vec<_>>()
                    .join(", ");
                line.push_str(&format!(" utterances=[{per_sentence}]"));
            }
        }
        line
    }

    /// Build the LLM-only stage breakdown shown in chat.
    pub fn llm_timing(&self) -> LlmTiming {
        let mut total_ms = 0u64;
        let mut tools_ms = 0u64;
        let rounds = self
            .llm_rounds
            .iter()
            .map(|round| {
                total_ms = total_ms.saturating_add(round.total_ms);
                let tools = self
                    .tools
                    .iter()
                    .filter(|tool| tool.round == round.round)
                    .map(|tool| {
                        tools_ms = tools_ms.saturating_add(tool.duration_ms);
                        LlmToolTiming {
                            name: tool.name.clone(),
                            duration_ms: tool.duration_ms,
                        }
                    })
                    .collect();
                LlmRoundTiming {
                    round: round.round,
                    wait_ms: round.ttft_ms,
                    generation_ms: round.total_ms.saturating_sub(round.ttft_ms),
                    total_ms: round.total_ms,
                    first_sentence_ms: round.first_sentence_ms,
                    tools,
                }
            })
            .collect();
        LlmTiming {
            total_ms,
            tools_ms,
            rounds,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSummary {
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub status: String,
}

impl From<windows_media::NowPlaying> for MediaSummary {
    fn from(value: windows_media::NowPlaying) -> Self {
        MediaSummary {
            app_id: value.app_id,
            title: value.title,
            artist: value.artist,
            album: value.album,
            status: value.status,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum EngineEvent {
    StateChanged(AssistantState),
    AudioLevel {
        input: f32,
        output: f32,
    },
    Transcript {
        text: String,
        source: TranscriptSource,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
    },
    AssistantSentence(String),
    /// Raw answer text delta for immediate UI rendering while the model and
    /// TTS are still working.
    AssistantDelta(String),
    /// Streaming model reasoning/thinking text (never spoken).
    AssistantReasoningDelta(String),
    AssistantReply {
        text: String,
        #[serde(default)]
        reasoning: String,
        llm_ttft_ms: u64,
        tts_first_ms: u64,
        total_ms: u64,
        interrupted: bool,
    },
    TurnPerf(TurnMetrics),
    ToolStarted {
        name: String,
        #[serde(default)]
        detail: String,
    },
    ToolFinished {
        name: String,
        summary: String,
        #[serde(default)]
        sources: Vec<SourceLink>,
    },
    /// Current human-readable phase of the assistant (searching, analyzing,
    /// generating an answer, running a scenario, etc.).
    Status {
        label: String,
        detail: String,
    },
    ReminderFired {
        id: i64,
        label: String,
    },
    NowPlaying(Option<MediaSummary>),
    BargeModeChanged(BargeMode),
    TtsVolumeChanged(f32),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub name: String,
    /// `image` (base64 data) or `text` (UTF-8 file contents).
    pub kind: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum EngineCommand {
    SubmitText {
        text: String,
        speak: bool,
        #[serde(default)]
        attachments: Vec<ChatAttachment>,
    },
    TriggerListen,
    InterruptSpeech,
    SetMuted(bool),
    ToggleMute,
    SetBargeMode(BargeMode),
    SetTtsVolume(f32),
    ApplySettings(Box<Settings>),
    RescanPcMap,
    ResetConversation,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EngineControl {
    state: AssistantState,
    muted: bool,
    shutdown: bool,
}

impl Default for EngineControl {
    fn default() -> Self {
        EngineControl {
            state: AssistantState::Idle,
            muted: false,
            shutdown: false,
        }
    }
}

impl EngineControl {
    /// Apply commands whose effect is purely state-machine logic. Returns the
    /// events the frontend must see. Side effects (wake/TTS) live in the engine.
    fn apply(&mut self, command: &EngineCommand) -> Vec<EngineEvent> {
        match command {
            EngineCommand::SetMuted(muted) => {
                self.muted = *muted;
                self.state = if *muted {
                    AssistantState::Muted
                } else {
                    AssistantState::Idle
                };
                vec![EngineEvent::StateChanged(self.state)]
            }
            EngineCommand::ToggleMute => {
                self.muted = !self.muted;
                self.state = if self.muted {
                    AssistantState::Muted
                } else {
                    AssistantState::Idle
                };
                vec![EngineEvent::StateChanged(self.state)]
            }
            EngineCommand::Shutdown => {
                self.shutdown = true;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn transition(&mut self, state: AssistantState) -> Option<EngineEvent> {
        if self.state == state {
            return None;
        }
        self.state = state;
        Some(EngineEvent::StateChanged(state))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnOrigin {
    Voice,
    Text,
}

impl TurnOrigin {
    fn transcript_source(self) -> TranscriptSource {
        match self {
            TurnOrigin::Voice => TranscriptSource::Voice,
            TurnOrigin::Text => TranscriptSource::Text,
        }
    }
}

struct QueuedTurn {
    text: String,
    speak: bool,
    origin: TurnOrigin,
    wake: Option<WakeMetrics>,
    attachments: Vec<ChatAttachment>,
}

struct ReminderJob {
    id: i64,
    label: String,
}

enum TurnSignal {
    Sentence(String),
    Barge(BargeSignal),
}

enum BargeSignal {
    Wake,
    SpeechStart,
    Command(String, Option<WakeMetrics>),
}

struct TurnTaskResult {
    history: Vec<Value>,
    result: std::result::Result<String, String>,
    metrics: LlmTurnMetrics,
}

struct StartedTurn {
    active: ActiveTurn,
    join: JoinHandle<TurnTaskResult>,
    signals: mpsc::UnboundedReceiver<TurnSignal>,
}

struct ActiveTurn {
    started: Instant,
    origin: TurnOrigin,
    speak: bool,
    generation: u64,
    history_before: Vec<Value>,
    user_text: String,
    interrupted: Arc<AtomicBool>,
    first_sentence_at: Option<Instant>,
    limiter: TtsLimiter,
    partial: String,
    spoke_any: bool,
    wake: Option<WakeMetrics>,
    prompt_memory_ms: u64,
    barge_signals: Option<mpsc::UnboundedSender<TurnSignal>>,
    barge: Option<BargeGuard>,
    barge_handover: bool,
    outcome: Option<TurnTaskResult>,
}

/// Owns the barge watcher thread. Disarming prevents the handover path from
/// calling `wake.stop_barge()`, which would reset the in-progress command mode.
struct BargeGuard {
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    realtime: Arc<AtomicBool>,
    disarmed: bool,
}

impl BargeGuard {
    fn new(
        done: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
        realtime: Arc<AtomicBool>,
    ) -> Self {
        Self {
            done,
            thread: Some(thread),
            realtime,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }

    fn should_stop_wake(&self) -> bool {
        !self.disarmed
    }

    fn is_realtime(&self) -> bool {
        self.realtime.load(Ordering::SeqCst)
    }

    fn shutdown(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for BargeGuard {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct TtsWait {
    token: u64,
    kind: WaitKind,
    join: JoinHandle<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitKind {
    Turn,
    Reminder,
}

enum NextWork {
    None,
    Turn(Box<StartedTurn>),
    Reminder(TtsWait),
}

enum CommandOutcome {
    Continue(Option<NextWork>),
    Shutdown,
}

/// Frontend handle returned by [`JarvisEngine::start`].
pub struct EngineHandle {
    command_tx: mpsc::UnboundedSender<EngineCommand>,
    event_tx: broadcast::Sender<EngineEvent>,
    join: JoinHandle<Result<()>>,
}

impl EngineHandle {
    pub fn command_sender(&self) -> mpsc::UnboundedSender<EngineCommand> {
        self.command_tx.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.event_tx.subscribe()
    }

    pub fn send(
        &self,
        command: EngineCommand,
    ) -> std::result::Result<(), mpsc::error::SendError<EngineCommand>> {
        self.command_tx.send(command)
    }

    pub async fn wait(self) -> Result<()> {
        self.join.await.context("engine task")?
    }

    pub async fn shutdown(self) -> Result<()> {
        let _ = self.command_tx.send(EngineCommand::Shutdown);
        self.wait().await
    }
}

fn audio_level_changed(previous: (f32, f32), input: f32, output: f32) -> bool {
    let delta = (input - previous.0).abs().max((output - previous.1).abs());
    delta > 0.01 || ((input == 0.0 && output == 0.0) && (previous.0 != 0.0 || previous.1 != 0.0))
}

fn tts_volume_changed(previous: f32, current: f32) -> bool {
    (current - previous).abs() > 0.001
}

fn live_barge_block_reason(
    aec_enabled: bool,
    wake_running: bool,
    loopback_healthy: bool,
) -> Option<&'static str> {
    if !aec_enabled {
        Some("AEC_ENABLED=false")
    } else if !wake_running {
        Some("wake listener is not running")
    } else if !loopback_healthy {
        Some("WASAPI loopback is not healthy")
    } else {
        None
    }
}

/// Remove stale `wake_*.wav` / `tts_*.wav` files from previous runs. Cleanup
/// failures are deliberately ignored so a read-only temp directory cannot
/// prevent the engine from starting.
fn cleanup_stale_audio_files(dir: &std::path::Path) {
    const MAX_AGE: Duration = Duration::from_secs(60 * 60);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !(name.starts_with("wake_") || name.starts_with("tts_")) || !name.ends_with(".wav") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if now.duration_since(modified).is_ok_and(|age| age > MAX_AGE) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

pub struct JarvisEngine {
    cfg: Config,
    store: MemoryStore,
    client: reqwest::Client,
    events: broadcast::Sender<EngineEvent>,
    tts: Arc<Tts>,
    tts_handle: TtsHandle,
    wake: Option<WakeHandle>,
    wake_retry_at: Instant,
    history: Vec<Value>,
    control: EngineControl,
    queued_turns: VecDeque<QueuedTurn>,
    queued_reminders: VecDeque<ReminderJob>,
    listen_after_turn: bool,
    realtime_barge_pending: bool,
    reminder_task: Option<JoinHandle<()>>,
    media_task: Option<JoinHandle<()>>,
    audio_route_epoch: u64,
    last_tts_reopen: Option<Instant>,
    last_audio_level: (f32, f32),
    last_tts_volume: f32,
    wait_token: u64,
    reset_history_pending: bool,
    recent_spoken: String,
}

impl JarvisEngine {
    /// Start the engine on the current Tokio runtime. The returned handle owns
    /// the command/event channels and can be used by a CLI, Tauri, or tests.
    pub fn start(cfg: Config) -> Result<EngineHandle> {
        let store = init_memory(&cfg)?;
        cfg.publish();
        audio::reset_audio_levels();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .tcp_nodelay(true)
            .build()?;
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let tts = Arc::new(Tts::spawn(cfg.clone()));
        let tts_handle = tts.handle();
        let engine_cfg_for_prompt = cfg.clone();

        let engine = JarvisEngine {
            cfg,
            store,
            client,
            events: event_tx.clone(),
            tts,
            tts_handle,
            wake: None,
            wake_retry_at: Instant::now() + Duration::from_secs(10),
            history: vec![system_message_for(&engine_cfg_for_prompt)],
            control: EngineControl::default(),
            queued_turns: VecDeque::new(),
            queued_reminders: VecDeque::new(),
            listen_after_turn: false,
            realtime_barge_pending: false,
            reminder_task: None,
            media_task: None,
            audio_route_epoch: audio::output_route_epoch(),
            last_tts_reopen: None,
            last_audio_level: (0.0, 0.0),
            last_tts_volume: crate::tts::global_volume(),
            wait_token: 0,
            reset_history_pending: false,
            recent_spoken: String::new(),
        };

        let join = tokio::spawn(async move { engine.run(command_rx).await });
        Ok(EngineHandle {
            command_tx,
            event_tx,
            join,
        })
    }

    pub async fn rescan_pc_map() -> Result<std::path::PathBuf> {
        tokio::task::spawn_blocking(crate::pc_control::rescan_pc_map)
            .await
            .context("pc_map rescan task")?
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<EngineCommand>) -> Result<()> {
        self.emit(EngineEvent::StateChanged(self.control.state));
        self.tts.warmup();

        let cleanup_dir = self.cfg.temp_dir.clone();
        let _ = tokio::task::spawn_blocking(move || cleanup_stale_audio_files(&cleanup_dir)).await;
        let _ = tokio::task::spawn_blocking(crate::pc_control::auto_generate_pc_map).await;

        let stt_cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || stt::warmup(&stt_cfg));

        if self.cfg.wake_enabled {
            // MCP server launches and microphone/model startup are independent;
            // start listening while MCP handshakes are still in flight.
            let (_, wake_ready) = tokio::join!(mcp::init(), self.ensure_wake());
            let _ = wake_ready;
        } else {
            mcp::init().await;
        }

        let (mut reminder_rx, reminder_task) = spawn_reminder_task(self.store.clone());
        self.reminder_task = Some(reminder_task);
        self.media_task = Some(spawn_media_poll(self.events.clone()));

        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let mut active: Option<ActiveTurn> = None;
        let mut active_join: Option<JoinHandle<TurnTaskResult>> = None;
        let mut active_rx: Option<mpsc::UnboundedReceiver<TurnSignal>> = None;
        let mut tts_wait: Option<TtsWait> = None;

        macro_rules! apply_next {
            ($next:expr) => {
                match $next {
                    NextWork::None => {}
                    NextWork::Turn(started) => {
                        let started = *started;
                        active = Some(started.active);
                        active_join = Some(started.join);
                        active_rx = Some(started.signals);
                    }
                    NextWork::Reminder(wait) => {
                        tts_wait = Some(wait);
                    }
                }
            };
        }

        loop {
            tokio::select! {
                biased;

                command = commands.recv() => {
                    let Some(command) = command else { break; };
                    match self.handle_command(command, &mut active, &mut tts_wait).await {
                        CommandOutcome::Shutdown => break,
                        CommandOutcome::Continue(next) => {
                            if let Some(next) = next {
                                apply_next!(next);
                            }
                        }
                    }
                }

                result = async {
                    match active_join.as_mut() {
                        Some(join) => join.await,
                        None => std::future::pending().await,
                    }
                }, if active_join.is_some() => {
                    active_join = None;
                    if let Some(mut rx) = active_rx.take() {
                        while let Ok(signal) = rx.try_recv() {
                            match signal {
                                TurnSignal::Sentence(sentence) => {
                                    self.handle_sentence(&mut active, sentence);
                                }
                                TurnSignal::Barge(signal) => {
                                    self.handle_barge(&mut active, signal);
                                }
                            }
                        }
                    }
                    match result {
                        Ok(task) => {
                            if let Some(turn) = active.as_mut() {
                                turn.outcome = Some(task);
                            }
                            if let Some(next) = self.after_llm(&mut active, &mut tts_wait).await {
                                apply_next!(next);
                            }
                        }
                        Err(err) => {
                            self.emit(EngineEvent::Error(format!("LLM task failed: {err}")));
                            if let Some(mut turn) = active.take() {
                                self.stop_barge(&mut turn);
                            }
                            self.history = vec![system_message_for(&self.cfg)];
                            let next = self.next_idle_work(false).await;
                            apply_next!(next);
                        }
                    }
                }

                signal = async {
                    match active_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                }, if active_rx.is_some() => {
                    match signal {
                        Some(TurnSignal::Sentence(sentence)) => {
                            self.handle_sentence(&mut active, sentence);
                        }
                        Some(TurnSignal::Barge(signal)) => {
                            self.handle_barge(&mut active, signal);
                        }
                        None => active_rx = None,
                    }
                }

                result = async {
                    match tts_wait.as_mut() {
                        Some(wait) => (&mut wait.join).await,
                        None => std::future::pending().await,
                    }
                }, if tts_wait.is_some() => {
                    let wait = tts_wait.take().expect("tts wait");
                    if let Err(err) = result {
                        self.emit(EngineEvent::Error(format!("TTS wait failed: {err}")));
                    }
                    if wait.token == self.wait_token {
                        match wait.kind {
                            WaitKind::Turn => {
                                let next = match active.take() {
                                    Some(turn) => self.finish_turn(turn).await,
                                    None => self.next_idle_work(false).await,
                                };
                                apply_next!(next);
                            }
                            WaitKind::Reminder => {
                                let next = self.finish_reminder().await;
                                apply_next!(next);
                            }
                        }
                    }
                }

                job = reminder_rx.recv() => {
                    let Some(job) = job else { break; };
                    self.emit(EngineEvent::ReminderFired {
                        id: job.id,
                        label: job.label.clone(),
                    });
                    if self.control.muted || active.is_some() || tts_wait.is_some() {
                        self.queued_reminders.push_back(job);
                    } else if let Some(wait) = self.start_reminder(&job).await {
                        tts_wait = Some(wait);
                    }
                }

                _ = ticker.tick() => {
                    let input_level = audio::input_level();
                    let output_level = audio::output_level();
                    if audio_level_changed(self.last_audio_level, input_level, output_level) {
                        self.last_audio_level = (input_level, output_level);
                        self.emit(EngineEvent::AudioLevel {
                            input: input_level,
                            output: output_level,
                        });
                    }

                    let global_tts_volume = crate::tts::global_volume();
                    if tts_volume_changed(self.last_tts_volume, global_tts_volume) {
                        self.last_tts_volume = global_tts_volume;
                        self.tts_handle.set_volume(global_tts_volume);
                        self.emit(EngineEvent::TtsVolumeChanged(global_tts_volume));
                    }

                    let route_epoch = audio::output_route_epoch();
                    let debounce_ok = self
                        .last_tts_reopen
                        .is_none_or(|at| at.elapsed() >= Duration::from_millis(500));
                    let output_invalid =
                        debounce_ok && crate::tts::take_output_stream_invalid();
                    if debounce_ok
                        && (route_epoch != self.audio_route_epoch || output_invalid)
                    {
                        self.audio_route_epoch = route_epoch;
                        self.last_tts_reopen = Some(Instant::now());
                        self.tts_handle.reopen_output();
                    }
                    if active.is_none() && tts_wait.is_none() && !self.control.muted {
                        if let Some(started) = self.poll_wake().await {
                            active = Some(started.active);
                            active_join = Some(started.join);
                            active_rx = Some(started.signals);
                        }
                        self.check_wake().await;
                    }
                }
            }
        }

        self.stop_all(active, tts_wait, active_join, active_rx)
            .await;
        Ok(())
    }

    async fn handle_command(
        &mut self,
        command: EngineCommand,
        active: &mut Option<ActiveTurn>,
        tts_wait: &mut Option<TtsWait>,
    ) -> CommandOutcome {
        let events = self.control.apply(&command);
        for event in events {
            self.emit(event);
        }

        if self.control.shutdown {
            self.request_interrupt(active);
            self.tts.interrupt();
            return CommandOutcome::Shutdown;
        }

        match command {
            EngineCommand::SubmitText {
                text,
                speak,
                attachments,
            } => {
                if text.trim().is_empty() && attachments.is_empty() {
                    self.emit(EngineEvent::Error("empty text".to_string()));
                    return CommandOutcome::Continue(None);
                }
                let turn = QueuedTurn {
                    text,
                    speak,
                    origin: TurnOrigin::Text,
                    wake: None,
                    attachments,
                };
                if self.busy(active, tts_wait) {
                    self.request_interrupt(active);
                    self.queued_turns.push_back(turn);
                    CommandOutcome::Continue(None)
                } else {
                    CommandOutcome::Continue(Some(NextWork::Turn(Box::new(
                        self.start_turn(turn).await,
                    ))))
                }
            }
            EngineCommand::TriggerListen => {
                if self.control.muted {
                    self.emit(EngineEvent::Error(
                        "JARVIS is muted; unmute before listening".to_string(),
                    ));
                    return CommandOutcome::Continue(None);
                }
                if self.busy(active, tts_wait) {
                    self.request_interrupt(active);
                    self.listen_after_turn = true;
                    CommandOutcome::Continue(None)
                } else {
                    self.arm_listen(false).await;
                    CommandOutcome::Continue(None)
                }
            }
            EngineCommand::InterruptSpeech => {
                self.request_interrupt(active);
                if !self.control.muted && !self.busy(active, tts_wait) {
                    if let Some(wake) = &self.wake {
                        wake.resume();
                    }
                    self.set_state(AssistantState::Idle);
                }
                CommandOutcome::Continue(None)
            }
            EngineCommand::SetTtsVolume(volume) => {
                let volume = if volume.is_finite() {
                    volume.clamp(0.0, 1.0)
                } else {
                    1.0
                };
                self.cfg.tts_volume = volume;
                self.cfg.app_settings.tts.volume = (volume * 100.0).round() as u8;
                self.last_tts_volume = volume;
                self.tts.set_volume(volume);
                self.emit(EngineEvent::TtsVolumeChanged(volume));
                CommandOutcome::Continue(None)
            }
            EngineCommand::SetBargeMode(mode) => {
                self.cfg.voice_barge_mode = mode;
                self.cfg.realtime_barge_in = mode == BargeMode::Live;
                self.cfg.app_settings.barge_mode = mode;
                if let Some(wake) = &self.wake {
                    wake.set_barge_mode(mode);
                }
                if mode == BargeMode::Live {
                    let wake_running = self.wake.as_ref().is_some_and(WakeHandle::is_alive);
                    let loopback_healthy =
                        self.wake.as_ref().is_some_and(WakeHandle::loopback_healthy);
                    if let Some(reason) = live_barge_block_reason(
                        self.cfg.aec_enabled,
                        wake_running,
                        loopback_healthy,
                    ) {
                        self.emit(EngineEvent::Error(format!(
                            "live barge-in is waiting in classic fallback: {reason}. \
                             It activates when AEC and a healthy loopback are available."
                        )));
                    }
                }
                self.emit(EngineEvent::BargeModeChanged(mode));
                CommandOutcome::Continue(None)
            }
            EngineCommand::ApplySettings(settings) => {
                let settings = settings.as_ref().clone();
                let previous = self.cfg.app_settings.clone();
                let wake_changed = previous.stt != settings.stt
                    || previous.input != settings.input
                    || previous.barge_mode != settings.barge_mode;
                let mut previous_tts = previous.tts.clone();
                let mut next_tts = settings.tts.clone();
                previous_tts.volume = 0;
                next_tts.volume = 0;
                let tts_changed = previous_tts != next_tts;
                self.cfg.apply_settings(&settings);
                crate::tts::set_volume(self.cfg.tts_volume);
                self.last_tts_volume = self.cfg.tts_volume;
                if tts_changed {
                    self.tts = Arc::new(Tts::spawn(self.cfg.clone()));
                    self.tts_handle = self.tts.handle();
                    self.tts_handle.set_volume(self.cfg.tts_volume);
                } else {
                    self.tts_handle.set_volume(self.cfg.tts_volume);
                }
                if wake_changed {
                    if let Some(mut wake) = self.wake.take() {
                        wake.stop();
                    }
                    self.wake_retry_at = Instant::now();
                }
                if previous.services.memory
                    && !settings.services.memory
                    && let Some(first) = self.history.first_mut()
                    && let Some(text) = first["content"].as_str()
                {
                    // Drop injected memories from the active conversation prompt.
                    let truncated = text
                        .split("\n\n### ПАМЯТЬ О ПОЛЬЗОВАТЕЛЕ")
                        .next()
                        .unwrap_or(text)
                        .to_string();
                    first["content"] = json!(truncated);
                }
                self.audio_route_epoch = audio::output_route_epoch();
                self.emit(EngineEvent::BargeModeChanged(self.cfg.voice_barge_mode));
                CommandOutcome::Continue(None)
            }
            EngineCommand::RescanPcMap => {
                if let Err(err) = Self::rescan_pc_map().await {
                    self.emit(EngineEvent::Error(format!("pc_map rescan: {err:#}")));
                }
                CommandOutcome::Continue(None)
            }
            EngineCommand::ResetConversation => {
                self.queued_turns.clear();
                self.realtime_barge_pending = false;
                self.listen_after_turn = false;
                if self.busy(active, tts_wait) {
                    self.request_interrupt(active);
                    self.reset_history_pending = true;
                } else {
                    self.history = vec![system_message_for(&self.cfg)];
                    if !self.control.muted {
                        self.set_state(AssistantState::Idle);
                    }
                }
                CommandOutcome::Continue(None)
            }
            EngineCommand::SetMuted(_) | EngineCommand::ToggleMute => {
                if self.control.muted {
                    if let Some(wake) = &self.wake {
                        wake.pause();
                    }
                    self.tts.interrupt();
                    self.set_state(AssistantState::Muted);
                } else if self.busy(active, tts_wait) {
                    self.resume_wake();
                    self.set_state(
                        if active.as_ref().is_some_and(|turn| turn.outcome.is_some()) {
                            AssistantState::Speaking
                        } else {
                            AssistantState::Thinking
                        },
                    );
                } else {
                    return CommandOutcome::Continue(Some(self.next_idle_work(false).await));
                }
                CommandOutcome::Continue(None)
            }
            EngineCommand::Shutdown => unreachable!("shutdown handled above"),
        }
    }

    fn busy(&self, active: &Option<ActiveTurn>, tts_wait: &Option<TtsWait>) -> bool {
        active.is_some() || tts_wait.is_some()
    }

    fn remember_spoken(&mut self, sentence: &str) {
        self.recent_spoken.push_str(sentence);
        self.recent_spoken.push(' ');
        let len = self.recent_spoken.chars().count();
        if len > 1200 {
            self.recent_spoken = self.recent_spoken.chars().skip(len - 1200).collect();
        }
    }

    fn request_interrupt(&self, active: &mut Option<ActiveTurn>) {
        if let Some(turn) = active.as_mut() {
            turn.interrupted.store(true, Ordering::SeqCst);
        }
        self.tts.interrupt();
    }

    fn match_scenario(&self, text: &str) -> Option<Scenario> {
        let normalized = normalize_trigger(text);
        if normalized.is_empty() {
            return None;
        }
        self.cfg
            .app_settings
            .scenarios
            .iter()
            .filter(|scenario| scenario.enabled)
            .find(|scenario| {
                let trigger = normalize_trigger(&scenario.trigger);
                if trigger.chars().count() < 2 {
                    return false;
                }
                normalized == trigger
                    || (trigger.chars().count() >= 4 && normalized.contains(&trigger))
            })
            .cloned()
    }

    async fn start_turn(&mut self, turn: QueuedTurn) -> StartedTurn {
        let turn_started = Instant::now();
        let attachment_names: Vec<String> = turn
            .attachments
            .iter()
            .map(|attachment| attachment.name.clone())
            .collect();
        self.emit(EngineEvent::Transcript {
            text: turn.text.clone(),
            source: turn.origin.transcript_source(),
            attachments: attachment_names,
        });

        if !self.control.muted {
            self.set_state(AssistantState::Thinking);
        }
        self.emit(EngineEvent::Status {
            label: "Думаю".to_string(),
            detail: "Понимаю запрос…".to_string(),
        });

        let prompt_started = Instant::now();
        let system = system_message_for(&self.cfg);
        if self.history.is_empty() {
            self.history.push(system);
        } else {
            let previous = self.history.first().cloned();
            self.history[0] = llm::carry_tool_context(previous.as_ref(), system);
        }
        let prompt_memory_ms = prompt_started.elapsed().as_millis() as u64;

        let history_before = self.history.clone();
        let task_history = self.history.clone();

        let speak = turn.speak && !self.control.muted;
        // Audio ducking is scoped to the STT worker in `wake.rs`; thinking,
        // tool execution and TTS playback leave other media at full volume.
        self.tts.reset_turn_stats();
        let generation = self.tts.generation();

        let interrupted = Arc::new(AtomicBool::new(false));
        let (signal_tx, signal_rx) = mpsc::unbounded_channel();
        // Barge-in starts only when the first sentence actually reaches TTS
        // (see handle_sentence), not while LLM/tool work is still running.
        let barge_signals = speak.then(|| signal_tx.clone());

        let scenario = self.match_scenario(&turn.text);
        if let Some(active_scenario) = &scenario {
            self.emit(EngineEvent::Status {
                label: "Выполняю сценарий".to_string(),
                detail: active_scenario.name.clone(),
            });
        }
        let client = self.client.clone();
        let cfg = self.cfg.clone();
        let sentence_tx = signal_tx.clone();
        let task_interrupted = interrupted.clone();

        let join = if let Some(scenario) = scenario {
            let history = task_history;
            let user_text = turn.text.clone();
            let delta_events = self.events.clone();
            tokio::spawn(async move {
                let mut outputs = Vec::new();
                for action in &scenario.actions {
                    if let Some((tool, args)) = scenario_action_call(action) {
                        let output =
                            crate::tools::execute(&client, &cfg, tool, &args.to_string()).await;
                        outputs.push(output);
                    }
                }
                let failed = outputs
                    .iter()
                    .filter(|output| output.starts_with("Ошибка инструмента"))
                    .count();
                let reply = if scenario.actions.is_empty() {
                    format!("Сценарий «{}» пока не содержит действий.", scenario.name)
                } else if failed == 0 {
                    format!("Запускаю сценарий «{}».", scenario.name)
                } else {
                    format!(
                        "Сценарий «{}» выполнен частично: не удалось действий — {} из {}.",
                        scenario.name,
                        failed,
                        scenario.actions.len()
                    )
                };
                let _ = delta_events.send(EngineEvent::AssistantDelta(reply.clone()));
                let _ = sentence_tx.send(TurnSignal::Sentence(reply.clone()));
                let mut history = history;
                history.push(json!({"role": "user", "content": user_text}));
                history.push(json!({"role": "assistant", "content": reply.clone()}));
                TurnTaskResult {
                    history,
                    result: Ok(reply),
                    metrics: LlmTurnMetrics::default(),
                }
            })
        } else {
            let tool_started_events = self.events.clone();
            let tool_finished_events = self.events.clone();
            let delta_events = self.events.clone();
            let reasoning_events = self.events.clone();
            let status_events = self.events.clone();
            let on_sentence = move |sentence: &str| {
                let _ = sentence_tx.send(TurnSignal::Sentence(sentence.to_string()));
            };
            let on_delta = move |delta: &str| {
                if !delta.is_empty() {
                    let _ = delta_events.send(EngineEvent::AssistantDelta(delta.to_string()));
                }
            };
            let on_reasoning = move |delta: &str| {
                if !delta.is_empty() {
                    let _ = reasoning_events
                        .send(EngineEvent::AssistantReasoningDelta(delta.to_string()));
                }
            };
            let on_status = move |label: &str, detail: &str| {
                let _ = status_events.send(EngineEvent::Status {
                    label: label.to_string(),
                    detail: detail.to_string(),
                });
            };
            let on_tool_started = move |name: &str, detail: &str| {
                let _ = tool_started_events.send(EngineEvent::ToolStarted {
                    name: name.to_string(),
                    detail: detail.to_string(),
                });
            };
            let on_tool_finished = move |name: &str, summary: &str, sources: &[SourceLink]| {
                let _ = tool_finished_events.send(EngineEvent::ToolFinished {
                    name: name.to_string(),
                    summary: summary.to_string(),
                    sources: sources.to_vec(),
                });
            };
            let text = turn.text.clone();
            let attachments = turn.attachments.clone();
            tokio::spawn(async move {
                let mut history = task_history;
                let content = match build_user_content(&client, &cfg, &text, &attachments).await {
                    Ok(content) => content,
                    Err(err) => {
                        return TurnTaskResult {
                            history,
                            result: Err(format!("{err:#}")),
                            metrics: LlmTurnMetrics::default(),
                        };
                    }
                };
                history.push(json!({"role": "user", "content": content}));
                let callbacks = TurnCallbacks {
                    on_sentence: &on_sentence,
                    on_delta: &on_delta,
                    on_reasoning: &on_reasoning,
                    on_status: &on_status,
                    on_tool_started: &on_tool_started,
                    on_tool_finished: &on_tool_finished,
                };
                let (result, metrics) = llm::run_turn_with_metrics(
                    &client,
                    &cfg,
                    &mut history,
                    &callbacks,
                    &task_interrupted,
                )
                .await;
                TurnTaskResult {
                    history,
                    result: result.map_err(|err| format!("{err:#}")),
                    metrics,
                }
            })
        };

        let limiter = TtsLimiter::for_request(&self.cfg, &turn.text);

        StartedTurn {
            active: ActiveTurn {
                started: turn_started,
                origin: turn.origin,
                speak,
                generation,
                history_before,
                user_text: turn.text,
                interrupted,
                first_sentence_at: None,
                limiter,
                partial: String::new(),
                spoke_any: false,
                wake: turn.wake,
                prompt_memory_ms,
                barge_signals,
                barge: None,
                barge_handover: false,
                outcome: None,
            },
            join,
            signals: signal_rx,
        }
    }

    async fn after_llm(
        &mut self,
        active: &mut Option<ActiveTurn>,
        tts_wait: &mut Option<TtsWait>,
    ) -> Option<NextWork> {
        let should_wait = active
            .as_ref()
            .is_some_and(|turn| turn.speak && !self.control.muted && turn.spoke_any);
        if should_wait {
            *tts_wait = Some(self.spawn_tts_wait(WaitKind::Turn));
            None
        } else if let Some(turn) = active.take() {
            Some(self.finish_turn(turn).await)
        } else {
            None
        }
    }

    async fn finish_turn(&mut self, mut turn: ActiveTurn) -> NextWork {
        if turn.barge.as_ref().is_some_and(BargeGuard::is_realtime) {
            turn.barge_handover = true;
        }
        if turn.barge_handover {
            // Keep the wake listener in Mode::Command so the interrupting
            // utterance can finish and arrive as WakeEvent::Command.
            if let Some(guard) = turn.barge.as_mut() {
                guard.disarm();
            }
            self.realtime_barge_pending = true;
        }
        self.stop_barge(&mut turn);
        let tts_stats = self.tts.take_turn_stats();
        self.tts.reset();

        let total = turn.started.elapsed();
        let first_audio_from_turn = tts_stats
            .first_audio_at
            .map(|at| at.saturating_duration_since(turn.started));
        let tts_first = first_audio_from_turn.unwrap_or_default();
        let tts_playback_lag = match (tts_stats.first_audio_at, turn.first_sentence_at) {
            (Some(audio), Some(sentence)) => Some(audio.saturating_duration_since(sentence)),
            _ => None,
        };
        let interrupted = turn.interrupted.load(Ordering::SeqCst);
        let outcome = turn.outcome.take();
        let wake = turn.wake.clone();
        let llm_metrics = outcome
            .as_ref()
            .map(|result| result.metrics.clone())
            .unwrap_or_default();
        let media_started = llm_metrics.started_media;
        let reply_reasoning = llm_metrics.reasoning.clone();

        let origin = turn.origin.transcript_source();
        let vad_speech_ms = wake.as_ref().map(|w| w.vad_speech_ms).unwrap_or_default();
        let vad_tail_ms = wake.as_ref().map(|w| w.vad_tail_ms).unwrap_or_default();
        let stt_engine = wake
            .as_ref()
            .map(|w| w.stt_engine.clone())
            .unwrap_or_default();
        let stt_ms = wake.as_ref().map(|w| w.stt_ms).unwrap_or_default();
        let aliases_ms = wake.as_ref().map(|w| w.aliases_ms).unwrap_or_default();
        let first_audio_ms = first_audio_from_turn.map(|d| d.as_millis() as u64);
        let voice_e2e_ms = voice_e2e_ms(turn.origin, vad_tail_ms, stt_ms, first_audio_ms);
        if crate::logs::tts_enabled()
            && (tts_stats.engine.is_some() || tts_stats.synth_first_ms.is_some())
        {
            let utterances = if tts_stats.utterances.is_empty() {
                "-".to_string()
            } else {
                tts_stats
                    .utterances
                    .iter()
                    .map(|utterance| format!("{}/{}ms", utterance.engine, utterance.synth_ms))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            crate::logs::write_tts(
                &self.cfg,
                &format!(
                    "turn engine={} synth_first_ms={} utterance_synth_ms=[{}] first_audio={}ms playback_lag={}ms turn_total={}ms",
                    tts_stats.engine.as_deref().unwrap_or("-"),
                    tts_stats
                        .synth_first_ms
                        .map(|value| format!("{value}ms"))
                        .unwrap_or_else(|| "-".to_string()),
                    utterances,
                    first_audio_ms
                        .map(|value| format!("{value}ms"))
                        .unwrap_or_else(|| "-".to_string()),
                    tts_playback_lag
                        .map(|duration| format!("{}ms", duration.as_millis()))
                        .unwrap_or_else(|| "-".to_string()),
                    total.as_millis()
                ),
            );
        }

        self.emit(EngineEvent::TurnPerf(TurnMetrics {
            origin,
            vad_speech_ms,
            vad_tail_ms,
            stt_engine,
            stt_ms,
            aliases_ms,
            prompt_memory_ms: turn.prompt_memory_ms,
            llm_rounds: llm_metrics.rounds,
            tools: llm_metrics.tools,
            tts_engine: tts_stats.engine,
            tts_synth_first_ms: tts_stats.synth_first_ms,
            tts_utterances: tts_stats.utterances,
            first_audio_from_turn_ms: first_audio_ms,
            tts_playback_lag_ms: tts_playback_lag.map(|d| d.as_millis() as u64),
            total_ms: total.as_millis() as u64,
            voice_e2e_ms,
        }));

        let reply_text = match outcome {
            Some(result) => match result.result {
                Ok(text) if !interrupted => {
                    self.history = result.history;
                    text
                }
                Ok(_) => {
                    self.restore_interrupted_history(&turn);
                    interrupted_text(&turn.partial)
                }
                Err(err) => {
                    if interrupted {
                        self.restore_interrupted_history(&turn);
                        interrupted_text(&turn.partial)
                    } else {
                        self.history = turn.history_before.clone();
                        self.emit(EngineEvent::Error(err));
                        return self.next_idle_work(false).await;
                    }
                }
            },
            None => {
                self.history = turn.history_before.clone();
                self.emit(EngineEvent::Error(
                    "turn ended without a result".to_string(),
                ));
                return self.next_idle_work(false).await;
            }
        };

        let llm_ttft = turn
            .first_sentence_at
            .map(|at| at.saturating_duration_since(turn.started))
            .unwrap_or(total);
        self.emit(EngineEvent::AssistantReply {
            text: reply_text,
            reasoning: reply_reasoning,
            llm_ttft_ms: llm_ttft.as_millis() as u64,
            tts_first_ms: tts_first.as_millis() as u64,
            total_ms: total.as_millis() as u64,
            interrupted,
        });

        let allow_followup = turn.origin == TurnOrigin::Voice
            && turn.speak
            && self.cfg.continuous_chat
            && !interrupted;
        let media_active = if allow_followup {
            media_started
                || matches!(
                    windows_media::now_playing(false).await,
                    Ok(Some(now)) if now.status.eq_ignore_ascii_case("playing")
                )
        } else {
            false
        };
        if media_active {
            // Music/YouTube audio must not be transcribed as a follow-up.
            self.listen_after_turn = false;
        }
        self.next_idle_work(allow_followup && !media_active).await
    }

    fn restore_interrupted_history(&mut self, turn: &ActiveTurn) {
        self.history = turn.history_before.clone();
        self.history
            .push(json!({"role": "user", "content": turn.user_text}));
        self.history.push(json!({
            "role": "assistant",
            "content": "[ответ прерван пользователем]"
        }));
    }

    fn handle_sentence(&mut self, active: &mut Option<ActiveTurn>, sentence: String) {
        let Some(turn) = active.as_mut() else {
            return;
        };
        if turn.interrupted.load(Ordering::SeqCst) {
            return;
        }

        self.emit(EngineEvent::AssistantSentence(sentence.clone()));
        if turn.first_sentence_at.is_none() {
            turn.first_sentence_at = Some(Instant::now());
        }
        turn.partial.push_str(&sentence);
        turn.partial.push(' ');

        let speak = turn.speak && !self.control.muted;
        let generation = turn.generation;
        let allowed = if speak {
            turn.limiter.allow(&sentence)
        } else {
            false
        };
        let first = !turn.spoke_any;
        if speak && allowed {
            self.remember_spoken(&sentence);
            self.tts.say_with_generation(&sentence, generation);
            turn.spoke_any = true;
            if first {
                self.set_state(AssistantState::Speaking);
                if turn.barge.is_none()
                    && let Some(signals) = turn.barge_signals.clone()
                {
                    let interrupted = turn.interrupted.clone();
                    let guard = self.start_barge(&signals, &interrupted);
                    turn.barge = guard;
                }
            }
        }
    }

    fn handle_barge(&mut self, active: &mut Option<ActiveTurn>, signal: BargeSignal) {
        match signal {
            BargeSignal::Wake => self.listen_after_turn = true,
            BargeSignal::SpeechStart => {
                // The barge thread normally does this already; repeating it
                // here closes the race if the TTS wait completed first.
                self.request_interrupt(active);
                if let Some(turn) = active.as_mut() {
                    turn.barge_handover = true;
                    if let Some(guard) = turn.barge.as_mut() {
                        guard.disarm();
                    }
                }
                self.realtime_barge_pending = true;
                self.listen_after_turn = false;
                self.set_state(AssistantState::Listening);
            }
            BargeSignal::Command(text, wake) => {
                if is_self_echo_command(&text, &self.recent_spoken) {
                    if self.cfg.debug {
                        eprintln!(
                            "[{}] [barge] ignored self-echo: {text}",
                            crate::config::log_timestamp()
                        );
                    }
                    self.listen_after_turn = false;
                } else if is_stop_phrase(&text) {
                    self.listen_after_turn = false;
                } else {
                    self.queued_turns.push_back(QueuedTurn {
                        text,
                        speak: true,
                        origin: TurnOrigin::Voice,
                        wake,
                        attachments: Vec::new(),
                    });
                }
            }
        }
    }

    async fn next_idle_work(&mut self, allow_followup: bool) -> NextWork {
        if self.control.shutdown {
            return NextWork::None;
        }
        if self.reset_history_pending {
            self.reset_history_pending = false;
            self.history = vec![system_message_for(&self.cfg)];
        }

        if self.realtime_barge_pending {
            // The interrupting utterance is still being collected by the
            // wake listener; do not reset its segmenter or command window.
            self.set_state(AssistantState::Listening);
            return NextWork::None;
        }

        if let Some(turn) = self.queued_turns.pop_front() {
            return NextWork::Turn(Box::new(self.start_turn(turn).await));
        }

        if !self.control.muted
            && let Some(job) = self.queued_reminders.pop_front()
            && let Some(wait) = self.start_reminder(&job).await
        {
            if allow_followup {
                self.listen_after_turn = true;
            }
            return NextWork::Reminder(wait);
        }

        if !self.control.muted && (self.listen_after_turn || allow_followup) {
            self.listen_after_turn = false;
            if self.arm_listen(allow_followup).await {
                return NextWork::None;
            }
        }

        if self.control.muted {
            if let Some(wake) = &self.wake {
                wake.pause();
            }
            self.set_state(AssistantState::Muted);
        } else {
            self.resume_wake();
            self.set_state(AssistantState::Idle);
        }
        NextWork::None
    }

    async fn start_reminder(&mut self, job: &ReminderJob) -> Option<TtsWait> {
        if self.control.muted {
            self.queued_reminders.push_front(ReminderJob {
                id: job.id,
                label: job.label.clone(),
            });
            return None;
        }
        if let Some(wake) = &self.wake {
            wake.pause();
        }
        self.tts.reset_turn_stats();
        self.set_state(AssistantState::Speaking);
        self.tts.say(&format!("Напоминание: {}", job.label));
        Some(self.spawn_tts_wait(WaitKind::Reminder))
    }

    async fn finish_reminder(&mut self) -> NextWork {
        self.tts.reset();
        if let Some(wake) = &self.wake
            && !self.control.muted
        {
            wake.resume();
        }
        self.next_idle_work(false).await
    }

    fn spawn_tts_wait(&mut self, kind: WaitKind) -> TtsWait {
        self.wait_token += 1;
        let token = self.wait_token;
        let tts = self.tts.clone();
        let join = tokio::task::spawn_blocking(move || tts.wait_idle());
        TtsWait { token, kind, join }
    }

    fn start_barge(
        &self,
        signals: &mpsc::UnboundedSender<TurnSignal>,
        interrupted: &Arc<AtomicBool>,
    ) -> Option<BargeGuard> {
        let Some(wake) = &self.wake else {
            return None;
        };
        if !self.cfg.barge_in {
            return None;
        }

        wake.start_barge();
        let barge = wake.barge_handle();
        let signals = signals.clone();
        let interrupted = interrupted.clone();
        let tts = self.tts_handle.clone();
        let done = Arc::new(AtomicBool::new(false));
        let done_thread = done.clone();
        let realtime = Arc::new(AtomicBool::new(false));
        let realtime_thread = realtime.clone();

        let thread = std::thread::spawn(move || {
            while !done_thread.load(Ordering::Relaxed) {
                match barge.recv_timeout(Duration::from_millis(20)) {
                    Some(WakeEvent::Wake) => {
                        interrupted.store(true, Ordering::SeqCst);
                        tts.interrupt();
                        let _ = signals.send(TurnSignal::Barge(BargeSignal::Wake));
                        break;
                    }
                    Some(WakeEvent::BargeSpeechStart) => {
                        realtime_thread.store(true, Ordering::SeqCst);
                        interrupted.store(true, Ordering::SeqCst);
                        tts.interrupt();
                        let _ = signals.send(TurnSignal::Barge(BargeSignal::SpeechStart));
                        break;
                    }
                    Some(WakeEvent::Command(text)) => {
                        interrupted.store(true, Ordering::SeqCst);
                        tts.interrupt();
                        let metrics = barge.take_last_metrics();
                        let _ =
                            signals.send(TurnSignal::Barge(BargeSignal::Command(text, metrics)));
                        break;
                    }
                    Some(WakeEvent::Timeout) | None => {}
                }
            }
        });

        Some(BargeGuard::new(done, thread, realtime))
    }

    fn stop_barge(&self, turn: &mut ActiveTurn) {
        turn.barge_signals = None;
        let stop_wake = turn.barge.as_ref().is_none_or(BargeGuard::should_stop_wake);
        if let Some(mut guard) = turn.barge.take() {
            guard.shutdown();
        }
        if self.cfg.barge_in
            && stop_wake
            && let Some(wake) = &self.wake
        {
            wake.stop_barge();
        }
    }

    async fn poll_wake(&mut self) -> Option<StartedTurn> {
        let mut events = Vec::new();
        if let Some(wake) = &self.wake {
            while let Some(event) = wake.try_recv() {
                events.push(event);
            }
        }

        for event in events {
            match event {
                WakeEvent::Wake => {
                    self.set_state(AssistantState::Listening);
                    if self.cfg.wake_beep {
                        self.tts.beep();
                    }
                }
                WakeEvent::Timeout => {
                    self.realtime_barge_pending = false;
                    self.set_state(AssistantState::Idle);
                    if !self.control.muted {
                        // Defense in depth: the listener now returns to Idle
                        // itself, but a stale pause must never leave the wake
                        // word permanently dead.
                        self.resume_wake();
                    }
                }
                WakeEvent::BargeSpeechStart => {
                    self.realtime_barge_pending = true;
                    self.set_state(AssistantState::Listening);
                }
                WakeEvent::Command(text) => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    if self.realtime_barge_pending
                        && is_self_echo_command(&text, &self.recent_spoken)
                    {
                        if self.cfg.debug {
                            eprintln!(
                                "[{}] [barge] ignored self-echo: {text}",
                                crate::config::log_timestamp()
                            );
                        }
                        self.realtime_barge_pending = false;
                        self.listen_after_turn = false;
                        self.set_state(AssistantState::Idle);
                        self.resume_wake();
                        continue;
                    }
                    if self.realtime_barge_pending {
                        self.realtime_barge_pending = false;
                        if is_stop_phrase(&text) {
                            self.listen_after_turn = false;
                            self.set_state(AssistantState::Idle);
                            self.resume_wake();
                            continue;
                        }
                    }
                    let wake = self.wake.as_ref().and_then(|wake| wake.take_last_metrics());
                    return Some(
                        self.start_turn(QueuedTurn {
                            text,
                            speak: true,
                            origin: TurnOrigin::Voice,
                            wake,
                            attachments: Vec::new(),
                        })
                        .await,
                    );
                }
            }
        }
        None
    }

    async fn check_wake(&mut self) {
        if !self.cfg.wake_enabled || self.control.muted {
            return;
        }
        if self.wake.as_ref().is_some_and(|wake| !wake.is_alive()) {
            if let Some(mut wake) = self.wake.take() {
                wake.stop();
            }
            self.emit(EngineEvent::Error(
                "wake listener stopped; restarting".to_string(),
            ));
            self.wake_retry_at = Instant::now();
        }
        if self.wake.is_none() && Instant::now() >= self.wake_retry_at {
            let _ = self.ensure_wake().await;
            self.wake_retry_at = Instant::now() + Duration::from_secs(10);
        }
    }

    async fn ensure_wake(&mut self) -> bool {
        if self.wake.as_ref().is_some_and(WakeHandle::is_alive) {
            return true;
        }
        if let Some(mut wake) = self.wake.take() {
            wake.stop();
        }
        let cfg = self.cfg.clone();
        match tokio::task::spawn_blocking(move || WakeHandle::start(&cfg)).await {
            Ok(Ok(wake)) => {
                self.wake = Some(wake);
                true
            }
            Ok(Err(err)) => {
                self.emit(EngineEvent::Error(format!("wake: {err:#}")));
                false
            }
            Err(err) => {
                self.emit(EngineEvent::Error(format!("wake task: {err}")));
                false
            }
        }
    }

    async fn arm_listen(&mut self, echo_guard: bool) -> bool {
        if self.control.muted {
            return false;
        }
        if !self.ensure_wake().await {
            return false;
        }
        if let Some(wake) = &self.wake {
            wake.arm_followup_with_guard(echo_guard);
            self.set_state(AssistantState::Listening);
            true
        } else {
            false
        }
    }

    fn resume_wake(&self) {
        if let Some(wake) = &self.wake {
            wake.resume();
        }
    }

    fn set_state(&mut self, state: AssistantState) {
        if let Some(event) = self.control.transition(state) {
            self.emit(event);
        }
    }

    fn emit(&self, event: EngineEvent) {
        let _ = self.events.send(event);
    }

    async fn stop_all(
        &mut self,
        active: Option<ActiveTurn>,
        tts_wait: Option<TtsWait>,
        active_join: Option<JoinHandle<TurnTaskResult>>,
        active_rx: Option<mpsc::UnboundedReceiver<TurnSignal>>,
    ) {
        if let Some(mut wake) = self.wake.take() {
            wake.stop();
        }
        self.tts_handle.interrupt();
        if let Some(task) = self.reminder_task.take() {
            task.abort();
        }
        if let Some(task) = self.media_task.take() {
            task.abort();
        }
        if let Some(mut turn) = active {
            turn.interrupted.store(true, Ordering::SeqCst);
            self.stop_barge(&mut turn);
        }
        if let Some(wait) = tts_wait {
            wait.join.abort();
        }
        if let Some(join) = active_join {
            join.abort();
        }
        if let Some(rx) = active_rx {
            drop(rx);
        }
    }
}

fn normalize_trigger(text: &str) -> String {
    text.to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn scenario_action_call(action: &crate::config::ScenarioAction) -> Option<(&'static str, Value)> {
    let value = action.value.trim();
    match action.kind.trim() {
        "open_app" if !value.is_empty() => Some(("open_app", json!({"name": value}))),
        "open_url" if !value.is_empty() => Some(("open_url", json!({"url": value}))),
        "set_volume" => value.parse::<i64>().ok().map(|volume| {
            (
                "audio_output",
                json!({
                    "action": "volume",
                    "target": "system",
                    "device": "",
                    "value": volume.clamp(0, 100)
                }),
            )
        }),
        "switch_output" if !value.is_empty() => Some((
            "audio_output",
            json!({"action": "set", "target": "system", "device": value}),
        )),
        "close_windows" => Some((
            "window_control",
            if value.is_empty() {
                json!({"action": "minimize_all"})
            } else {
                json!({"action": "close", "query": value})
            },
        )),
        "run_command" if !value.is_empty() => Some((
            "run_command",
            json!({"command": value, "shell": "powershell"}),
        )),
        _ => None,
    }
}

fn image_base64_payload(data: &str) -> &str {
    match data.find("base64,") {
        Some(position) => &data[position + "base64,".len()..],
        None => data,
    }
}

/// Fold attached files into the user message and route images through the
/// configured multimodal vision endpoint before starting the tool loop.
async fn build_user_content(
    client: &reqwest::Client,
    cfg: &Config,
    text: &str,
    attachments: &[ChatAttachment],
) -> Result<String> {
    if attachments.is_empty() {
        return Ok(text.to_string());
    }
    let mut blocks = Vec::new();
    for attachment in attachments {
        let name = if attachment.name.trim().is_empty() {
            "вложение"
        } else {
            attachment.name.trim()
        };
        if attachment.kind.eq_ignore_ascii_case("image") {
            if !cfg.app_settings.services.vision {
                anyhow::bail!("зрение экрана отключено в настройках сервисов");
            }
            let prompt = if text.trim().is_empty() {
                "Опиши подробно, что изображено на этом изображении. Выдели важный текст, ошибки и детали.".to_string()
            } else {
                format!(
                    "Пользователь спрашивает: {}\n\nОпиши изображение так, чтобы ответить на этот вопрос: важный текст, ошибки, детали интерфейса.",
                    text.trim()
                )
            };
            let data_url = if attachment.data.starts_with("data:image/") {
                attachment.data.clone()
            } else {
                format!(
                    "data:image/jpeg;base64,{}",
                    image_base64_payload(&attachment.data)
                )
            };
            let analysis = llm::analyze_image_url(
                client,
                cfg,
                &data_url,
                &prompt,
                cfg.max_tokens.clamp(256, 1200),
            )
            .await
            .with_context(|| format!("не удалось проанализировать изображение «{name}»"))?;
            blocks.push(format!("[Изображение «{name}»]\n{analysis}"));
        } else {
            let content: String = attachment.data.chars().take(20_000).collect();
            blocks.push(format!("[Файл «{name}»]\n{content}"));
        }
    }
    let joined = blocks.join("\n\n");
    if text.trim().is_empty() {
        Ok(joined)
    } else {
        Ok(format!("{joined}\n\n{text}"))
    }
}

fn init_memory(cfg: &Config) -> Result<MemoryStore> {
    if let Some(store) = memory::global() {
        return Ok(store.clone());
    }
    memory::init_global(&cfg.db_path)?;
    memory::global()
        .cloned()
        .context("memory store was not initialized")
}

fn spawn_reminder_task(
    store: MemoryStore,
) -> (mpsc::UnboundedReceiver<ReminderJob>, JoinHandle<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let now = chrono::Local::now().timestamp();
            match store.due_reminders(now) {
                Ok(reminders) => {
                    for reminder in reminders {
                        if tx
                            .send(ReminderJob {
                                id: reminder.id,
                                label: reminder.label,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
                Err(err) => eprintln!("timers: {err}"),
            }
        }
    });
    (rx, task)
}

fn spawn_media_poll(events: broadcast::Sender<EngineEvent>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut last: Option<MediaSummary> = None;
        let mut initialized = false;
        loop {
            if events.receiver_count() == 0 {
                initialized = false;
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            let current = windows_media::now_playing(false)
                .await
                .ok()
                .flatten()
                .map(MediaSummary::from);
            if (!initialized || current != last)
                && events
                    .send(EngineEvent::NowPlaying(current.clone()))
                    .is_ok()
            {
                last = current;
                initialized = true;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

fn interrupted_text(partial: &str) -> String {
    let partial = partial.trim();
    if partial.is_empty() {
        // Nothing was streamed/spoken yet: suppress the "interrupted" bubble
        // instead of polluting the dialogue when the user replaces a stalled
        // request with a new one.
        String::new()
    } else {
        partial.to_string()
    }
}

/// Perceived voice latency from the end of user speech to JARVIS audio. It is
/// only meaningful when the turn actually produced audio.
fn voice_e2e_ms(
    origin: TurnOrigin,
    vad_tail_ms: u64,
    stt_ms: u64,
    first_audio_ms: Option<u64>,
) -> Option<u64> {
    if origin != TurnOrigin::Voice {
        return None;
    }
    first_audio_ms.map(|ms| vad_tail_ms + stt_ms + ms)
}

fn normalized_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn is_self_echo_command(heard: &str, spoken: &str) -> bool {
    let heard_words = normalized_words(heard);
    let spoken_words = normalized_words(spoken);
    if heard_words.is_empty() || spoken_words.is_empty() {
        return false;
    }
    let heard_text = heard_words.join(" ");
    let spoken_text = spoken_words.join(" ");
    if heard_text.chars().count() >= 3
        && (spoken_text.contains(&heard_text) || heard_text.contains(&spoken_text))
    {
        return true;
    }
    if heard_words.len() < 2 {
        return false;
    }
    let overlap = heard_words
        .iter()
        .filter(|word| spoken_words.contains(word))
        .count();
    overlap * 100 >= heard_words.len() * 60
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

/// Ask one question without voice, wake word, reminders, or UI events.
pub async fn ask_once(client: &reqwest::Client, cfg: &Config, question: &str) -> Result<String> {
    let callbacks = TurnCallbacks::noop();
    ask_once_with_callbacks(client, cfg, question, &callbacks).await
}

/// Result of a headless one-shot ask, including the latency profile.
pub struct AskOutcome {
    pub answer: String,
    pub metrics: TurnMetrics,
}

/// Ask one question with caller-provided streaming/tool callbacks.
pub async fn ask_once_with_callbacks(
    client: &reqwest::Client,
    cfg: &Config,
    question: &str,
    callbacks: &TurnCallbacks<'_>,
) -> Result<String> {
    ask_once_with_metrics(client, cfg, question, callbacks)
        .await
        .map(|outcome| outcome.answer)
}

/// Ask one question and return both the answer and structured turn metrics.
pub async fn ask_once_with_metrics(
    client: &reqwest::Client,
    cfg: &Config,
    question: &str,
    callbacks: &TurnCallbacks<'_>,
) -> Result<AskOutcome> {
    let started = Instant::now();
    let _store = init_memory(cfg)?;
    cfg.publish();
    let _ = crate::pc_control::auto_generate_pc_map();
    mcp::init().await;

    // Warm the cached passport before the per-turn prompt timer so disk and
    // monitor discovery does not show up as prompt_memory_ms.
    let _ = crate::pc_control::environment_passport();
    let prompt_started = Instant::now();
    let mut history = vec![system_message_for(cfg)];
    let prompt_memory_ms = prompt_started.elapsed().as_millis() as u64;
    history.push(json!({"role": "user", "content": question}));
    let interrupted = AtomicBool::new(false);
    let (result, llm_metrics) =
        llm::run_turn_with_metrics(client, cfg, &mut history, callbacks, &interrupted).await;
    let answer = result?;
    let total_ms = started.elapsed().as_millis() as u64;

    Ok(AskOutcome {
        answer,
        metrics: TurnMetrics {
            origin: TranscriptSource::Text,
            prompt_memory_ms,
            llm_rounds: llm_metrics.rounds,
            tools: llm_metrics.tools,
            total_ms,
            ..TurnMetrics::default()
        },
    })
}

/// Current system prompt with user context, persisted memories and local time.
pub fn system_message() -> Value {
    match Config::active() {
        Some(cfg) => system_message_for(cfg),
        None => build_system_message(&Settings::default()),
    }
}

/// System prompt built with the live settings (personality, memory toggle).
pub fn system_message_for(cfg: &Config) -> Value {
    build_system_message(&cfg.app_settings)
}

fn is_russian_language(language: &str) -> bool {
    crate::config::normalize_language(language) == "ru-RU"
}

fn personality_section(personality: &PersonalitySettings, russian: bool) -> Option<String> {
    let mut sections = Vec::new();
    match personality.preset.as_str() {
        "concise" => sections.push(if russian {
            "### СТИЛЬ ОТВЕТОВ\nКраткий ассистент: отвечай по делу, без вступлений и повторов. Сначала главное, затем детали только по запросу."
        } else {
            "### RESPONSE STYLE\nConcise assistant: get to the point with no preambles or repetition. Lead with the answer, then add details only when asked."
        }.to_string()),
        "jarvis" => sections.push(if russian {
            "### СТИЛЬ ОТВЕТОВ\nТы — JARVIS: собранный, вежливый и уверенный помощник в духе Тони Старка. Говори с лёгкой сдержанной иронией, обращайся уважительно, решения предлагай чётко и по существу."
        } else {
            "### RESPONSE STYLE\nYou are JARVIS: a composed, polite, confident assistant in the spirit of Tony Stark. Speak with light, restrained wit, stay respectful, and give clear, practical answers."
        }.to_string()),
        "friendly" => sections.push(if russian {
            "### СТИЛЬ ОТВЕТОВ\nДружелюбный и тёплый ассистент: поддерживай собеседника, объясняй простыми словами, допускается лёгкий неформальный тон."
        } else {
            "### RESPONSE STYLE\nFriendly and warm assistant: be supportive, explain things in plain words, and keep a lightly informal tone."
        }.to_string()),
        "custom" if !personality.custom_prompt.trim().is_empty() => sections.push(format!(
            "{}\n{}",
            if russian {
                "### СТИЛЬ И ХАРАКТЕР"
            } else {
                "### STYLE & PERSONALITY"
            },
            personality.custom_prompt.trim()
        )),
        _ => {}
    }
    if personality.voice_concise {
        sections.push(if russian {
            "### КРАТКОСТЬ В ГОЛОСЕ\nПри голосовых ответах отвечай максимально кратко: 1–3 коротких предложения, без длинных перечислений и простыней."
        } else {
            "### VOICE CONCISENESS\nFor spoken replies, be as brief as possible: one to three short sentences, no long lists or walls of text."
        }.to_string());
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

fn build_system_message(settings: &Settings) -> Value {
    let now = chrono::Local::now();
    let stamp = now.format("%d.%m.%Y, %H:%M").to_string();
    let russian = is_russian_language(&settings.language);
    let prompt_name = if russian {
        "system_prompt.txt"
    } else {
        "system_prompt_en.txt"
    };
    let path = crate::config::resolve_runtime_path(prompt_name);
    let prompt = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        if russian {
            DEFAULT_SYSTEM_PROMPT_RU.to_string()
        } else {
            DEFAULT_SYSTEM_PROMPT_EN.to_string()
        }
    });

    let context_path = crate::config::resolve_runtime_path("user_context.txt");
    let context = std::fs::read_to_string(&context_path).unwrap_or_default();
    let mut prompt = with_user_context(prompt, &context, russian);

    if let Some(section) = personality_section(&settings.personality, russian) {
        prompt.push_str("\n\n");
        prompt.push_str(&section);
    }

    prompt.push_str("\n\n### ENVIRONMENT PASSPORT\n");
    prompt.push_str(crate::pc_control::environment_passport());

    if settings.services.memory
        && let Some(section) = memory_prompt_section(russian)
    {
        prompt.push_str("\n\n");
        prompt.push_str(&section);
    }

    let prompt = prompt.replace("{now}", &stamp);
    json!({"role": "system", "content": prompt})
}

const DEFAULT_SYSTEM_PROMPT_EN: &str = include_str!("../system_prompt_en.txt");
const DEFAULT_SYSTEM_PROMPT_RU: &str = include_str!("../system_prompt.txt");

fn with_user_context(mut prompt: String, context: &str, russian: bool) -> String {
    let context = context.trim_start_matches('\u{feff}').trim();
    if context.is_empty() {
        return prompt;
    }
    prompt.push_str(if russian {
        "\n\n### ПОЛЬЗОВАТЕЛЬСКИЙ КОНТЕКСТ\n"
    } else {
        "\n\n### USER CONTEXT\n"
    });
    prompt.push_str(context);
    prompt
}

fn memory_prompt_section(russian: bool) -> Option<String> {
    let store = memory::global()?;
    let items = store.list_memories(12).ok()?;
    if items.is_empty() {
        return None;
    }
    let mut section = String::from(if russian {
        "### ПАМЯТЬ О ПОЛЬЗОВАТЕЛЕ\n"
    } else {
        "### USER MEMORY\n"
    });
    for item in items {
        let content = item.content.replace(['\n', '\r'], " ");
        let category = item.category.replace(['\n', '\r'], " ");
        section.push_str(&format!("- [{category}] {}\n", clip(&content, 200)));
    }
    Some(section.trim_end().to_string())
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

struct TtsLimiter {
    chars: usize,
    sentences: usize,
    max_chars: usize,
    max_sentences: usize,
    muted: bool,
}

impl TtsLimiter {
    fn new(max_sentences: usize, max_chars: usize) -> Self {
        TtsLimiter {
            chars: 0,
            sentences: 0,
            max_chars,
            max_sentences,
            muted: false,
        }
    }

    fn for_request(cfg: &Config, request: &str) -> Self {
        let (max_sentences, max_chars) =
            detail_limits(request, cfg.tts_max_sentences, cfg.tts_max_chars);
        let detail_request = max_sentences > cfg.tts_max_sentences || max_chars > cfg.tts_max_chars;
        if cfg.app_settings.personality.voice_concise && !detail_request {
            return Self::new(max_sentences.min(2), max_chars.min(220));
        }
        Self::new(max_sentences, max_chars)
    }

    fn allow(&mut self, chunk: &str) -> bool {
        if self.muted {
            return false;
        }
        if self.sentences >= self.max_sentences || self.chars >= self.max_chars {
            self.muted = true;
            return false;
        }
        self.chars += chunk.chars().count();
        if matches!(chunk.chars().last(), Some('.' | '!' | '?' | '…')) {
            self.sentences += 1;
        }
        true
    }
}

fn detail_limits(request: &str, max_sentences: usize, max_chars: usize) -> (usize, usize) {
    let lower = request.to_lowercase().replace('ё', "е");
    const DETAIL_WORDS: &[&str] = &[
        "подробно",
        "подробнее",
        "полностью",
        "целиком",
        "детально",
        "перечисли",
    ];
    if DETAIL_WORDS.iter().any(|word| lower.contains(word)) {
        (max_sentences.max(8), max_chars.max(1_200))
    } else {
        (max_sentences, max_chars)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_helpers_match_triggers_and_map_actions() {
        assert_eq!(normalize_trigger("  Режим   работы! "), "режим работы");
        let volume = crate::config::ScenarioAction {
            kind: "set_volume".to_string(),
            value: "30".to_string(),
        };
        let (tool, args) = scenario_action_call(&volume).expect("volume action");
        assert_eq!(tool, "audio_output");
        assert_eq!(args["action"], "volume");
        assert_eq!(args["value"], 30);

        let close = crate::config::ScenarioAction {
            kind: "close_windows".to_string(),
            value: "".to_string(),
        };
        let (tool, args) = scenario_action_call(&close).expect("close action");
        assert_eq!(tool, "window_control");
        assert_eq!(args["action"], "minimize_all");

        let empty = crate::config::ScenarioAction {
            kind: "open_app".to_string(),
            value: "".to_string(),
        };
        assert!(scenario_action_call(&empty).is_none());
    }

    #[test]
    fn personality_presets_and_voice_concise_sections() {
        let jarvis = PersonalitySettings {
            preset: "jarvis".to_string(),
            ..Default::default()
        };
        assert!(
            personality_section(&jarvis, false)
                .unwrap()
                .contains("JARVIS")
        );
        assert!(
            personality_section(&jarvis, true)
                .unwrap()
                .contains("JARVIS")
        );

        let custom = PersonalitySettings {
            preset: "custom".to_string(),
            custom_prompt: "Будь краток и точен.".to_string(),
            voice_concise: true,
        };
        let section = personality_section(&custom, true).unwrap();
        assert!(section.contains("Будь краток и точен."));
        assert!(section.contains("КРАТКОСТЬ В ГОЛОСЕ"));
    }

    #[test]
    fn live_barge_fallback_reason_is_informative() {
        assert_eq!(
            live_barge_block_reason(false, true, true),
            Some("AEC_ENABLED=false")
        );
        assert_eq!(
            live_barge_block_reason(true, false, true),
            Some("wake listener is not running")
        );
        assert_eq!(
            live_barge_block_reason(true, true, false),
            Some("WASAPI loopback is not healthy")
        );
        assert_eq!(live_barge_block_reason(true, true, true), None);
    }

    #[test]
    fn stale_audio_cleanup_only_removes_old_temp_wavs() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-cleanup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("wake_old.wav");
        let fresh = dir.join("tts_fresh.wav");
        let keep = dir.join("keep.txt");
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&fresh, b"fresh").unwrap();
        std::fs::write(&keep, b"keep").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(7_200))
            .unwrap();

        cleanup_stale_audio_files(&dir);
        assert!(!old.exists());
        assert!(fresh.exists());
        assert!(keep.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn external_tts_volume_changes_are_detected() {
        assert!(!tts_volume_changed(0.5, 0.5005));
        assert!(tts_volume_changed(0.5, 0.51));
        assert!(tts_volume_changed(1.0, 0.0));
    }

    #[test]
    fn audio_level_telemetry_is_throttled() {
        assert!(!audio_level_changed((0.0, 0.0), 0.0, 0.0));
        assert!(!audio_level_changed((0.2, 0.1), 0.205, 0.105));
        assert!(audio_level_changed((0.2, 0.1), 0.22, 0.1));
        assert!(audio_level_changed((0.2, 0.1), 0.0, 0.0));
        assert!(audio_level_changed((0.0, 0.0), 0.0, 0.02));
    }

    #[test]
    fn events_serialize_with_typed_tags() {
        let state = EngineEvent::StateChanged(AssistantState::Muted);
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(value["type"], "state_changed");
        assert_eq!(value["data"], "muted");

        let level = EngineEvent::AudioLevel {
            input: 0.25,
            output: 0.5,
        };
        let value = serde_json::to_value(&level).unwrap();
        assert_eq!(value["type"], "audio_level");
        assert_eq!(value["data"]["input"], 0.25);
        assert_eq!(value["data"]["output"], 0.5);

        let transcript = EngineEvent::Transcript {
            text: "hello".to_string(),
            source: TranscriptSource::Voice,
            attachments: Vec::new(),
        };
        let value = serde_json::to_value(&transcript).unwrap();
        assert_eq!(value["type"], "transcript");
        assert_eq!(value["data"]["source"], "voice");

        let reasoning_delta = EngineEvent::AssistantReasoningDelta("step".to_string());
        let value = serde_json::to_value(&reasoning_delta).unwrap();
        assert_eq!(value["type"], "assistant_reasoning_delta");
        assert_eq!(value["data"], "step");

        let reply = EngineEvent::AssistantReply {
            text: "done".to_string(),
            reasoning: "think".to_string(),
            llm_ttft_ms: 10,
            tts_first_ms: 20,
            total_ms: 30,
            interrupted: false,
        };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["type"], "assistant_reply");
        assert_eq!(value["data"]["total_ms"], 30);
        assert_eq!(value["data"]["reasoning"], "think");

        let now = EngineEvent::NowPlaying(None);
        let value = serde_json::to_value(&now).unwrap();
        assert_eq!(value["type"], "now_playing");
        assert!(value["data"].is_null());

        let tool = EngineEvent::ToolFinished {
            name: "get_time".to_string(),
            summary: "12:00".to_string(),
            sources: vec![SourceLink {
                title: "Example".to_string(),
                url: "https://example.com".to_string(),
                snippet: String::new(),
            }],
        };
        let value = serde_json::to_value(&tool).unwrap();
        assert_eq!(value["type"], "tool_finished");
        assert_eq!(value["data"]["name"], "get_time");
        assert_eq!(value["data"]["sources"][0]["title"], "Example");
        assert_eq!(value["data"]["sources"][0]["url"], "https://example.com");

        let reminder = EngineEvent::ReminderFired {
            id: 7,
            label: "tea".to_string(),
        };
        let value = serde_json::to_value(&reminder).unwrap();
        assert_eq!(value["type"], "reminder_fired");
        assert_eq!(value["data"]["id"], 7);

        let error = EngineEvent::Error("boom".to_string());
        let value = serde_json::to_value(&error).unwrap();
        assert_eq!(value["type"], "error");
        assert_eq!(value["data"], "boom");
    }

    #[test]
    fn turn_perf_serializes_structured_metrics() {
        let metrics = TurnMetrics {
            origin: TranscriptSource::Voice,
            vad_speech_ms: 1_240,
            vad_tail_ms: 700,
            stt_engine: "gigaam".to_string(),
            stt_ms: 420,
            aliases_ms: 2,
            prompt_memory_ms: 1,
            llm_rounds: vec![
                llm::LlmRoundMetrics {
                    round: 1,
                    ttft_ms: 300,
                    first_sentence_ms: Some(640),
                    total_ms: 700,
                },
                llm::LlmRoundMetrics {
                    round: 2,
                    ttft_ms: 210,
                    first_sentence_ms: None,
                    total_ms: 260,
                },
            ],
            tools: vec![llm::ToolCallMetrics {
                name: "see_screen".to_string(),
                duration_ms: 850,
                round: 1,
                capture_ms: Some(120),
                vision_http_ms: Some(700),
            }],
            tts_engine: Some("supertonic".to_string()),
            tts_synth_first_ms: Some(310),
            tts_utterances: vec![TtsUtteranceMetric {
                engine: "supertonic".to_string(),
                synth_ms: 310,
            }],
            first_audio_from_turn_ms: Some(1_120),
            tts_playback_lag_ms: Some(50),
            total_ms: 2_345,
            voice_e2e_ms: Some(2_240),
        };
        let event = EngineEvent::TurnPerf(metrics);
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "turn_perf");
        assert_eq!(value["data"]["origin"], "voice");
        assert_eq!(value["data"]["stt_engine"], "gigaam");
        assert_eq!(value["data"]["llm_rounds"][0]["round"], 1);
        assert_eq!(value["data"]["llm_rounds"][1]["round"], 2);
        assert_eq!(value["data"]["tools"][0]["name"], "see_screen");
        assert_eq!(value["data"]["tools"][0]["capture_ms"], 120);
        assert_eq!(value["data"]["tools"][0]["vision_http_ms"], 700);
        assert_eq!(value["data"]["tts_utterances"][0]["synth_ms"], 310);
        assert_eq!(value["data"]["voice_e2e_ms"], 2_240);

        let decoded: EngineEvent = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn turn_perf_omits_unmeasured_optional_fields() {
        let event = EngineEvent::TurnPerf(TurnMetrics {
            origin: TranscriptSource::Text,
            total_ms: 120,
            ..TurnMetrics::default()
        });
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "turn_perf");
        assert_eq!(value["data"]["origin"], "text");
        assert_eq!(value["data"]["total_ms"], 120);
        assert!(value["data"]["tts_engine"].is_null());
    }

    #[test]
    fn llm_timing_groups_rounds_and_tools() {
        let metrics = TurnMetrics {
            llm_rounds: vec![
                llm::LlmRoundMetrics {
                    round: 1,
                    ttft_ms: 300,
                    first_sentence_ms: None,
                    total_ms: 700,
                },
                llm::LlmRoundMetrics {
                    round: 2,
                    ttft_ms: 210,
                    first_sentence_ms: Some(420),
                    total_ms: 900,
                },
            ],
            tools: vec![
                llm::ToolCallMetrics {
                    name: "open_url".to_string(),
                    duration_ms: 150,
                    round: 1,
                    capture_ms: None,
                    vision_http_ms: None,
                },
                llm::ToolCallMetrics {
                    name: "fetch_page".to_string(),
                    duration_ms: 250,
                    round: 2,
                    capture_ms: None,
                    vision_http_ms: None,
                },
            ],
            ..TurnMetrics::default()
        };
        let timing = metrics.llm_timing();
        assert_eq!(timing.total_ms, 1_600);
        assert_eq!(timing.tools_ms, 400);
        assert_eq!(timing.rounds.len(), 2);
        assert_eq!(timing.rounds[0].wait_ms, 300);
        assert_eq!(timing.rounds[0].generation_ms, 400);
        assert_eq!(timing.rounds[0].tools.len(), 1);
        assert_eq!(timing.rounds[0].tools[0].name, "open_url");
        assert_eq!(timing.rounds[0].tools[0].duration_ms, 150);
        assert_eq!(timing.rounds[1].generation_ms, 690);
        assert_eq!(timing.rounds[1].first_sentence_ms, Some(420));
        assert_eq!(timing.rounds[1].tools[0].name, "fetch_page");
    }

    #[test]
    fn barge_guard_disarm_blocks_wake_mode_reset() {
        let done = Arc::new(AtomicBool::new(false));
        let realtime = Arc::new(AtomicBool::new(false));
        let mut guard = BargeGuard::new(done, std::thread::spawn(|| {}), realtime);
        assert!(guard.should_stop_wake());
        assert!(!guard.is_realtime());
        guard.disarm();
        assert!(
            !guard.should_stop_wake(),
            "disarmed handover must not reset wake Mode::Command"
        );
        guard.shutdown();
    }

    #[test]
    fn commands_serialize_for_tauri() {
        let command = EngineCommand::SubmitText {
            text: "hi".to_string(),
            speak: false,
            attachments: Vec::new(),
        };
        let value = serde_json::to_value(&command).unwrap();
        assert_eq!(value["type"], "submit_text");
        assert_eq!(value["data"]["text"], "hi");

        let mute = serde_json::to_value(EngineCommand::SetMuted(true)).unwrap();
        assert_eq!(mute["type"], "set_muted");
        assert_eq!(mute["data"], true);

        let barge = serde_json::to_value(EngineCommand::SetBargeMode(BargeMode::Live)).unwrap();
        assert_eq!(barge["type"], "set_barge_mode");
        assert_eq!(barge["data"], "live");

        let volume = serde_json::to_value(EngineCommand::SetTtsVolume(0.4)).unwrap();
        assert_eq!(volume["type"], "set_tts_volume");
        assert!((volume["data"].as_f64().unwrap() - 0.4).abs() < 1e-6);

        let rescan = serde_json::to_value(EngineCommand::RescanPcMap).unwrap();
        assert_eq!(rescan["type"], "rescan_pc_map");
        assert!(rescan["data"].is_null());
    }

    #[test]
    fn barge_mode_event_serializes() {
        let event = EngineEvent::BargeModeChanged(BargeMode::Classic);
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "barge_mode_changed");
        assert_eq!(value["data"], "classic");
    }

    #[test]
    fn tts_volume_event_serializes() {
        let event = EngineEvent::TtsVolumeChanged(0.65);
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "tts_volume_changed");
        assert!((value["data"].as_f64().unwrap() - 0.65).abs() < 1e-6);
    }

    #[test]
    fn control_transitions_cover_mute_and_shutdown() {
        let mut control = EngineControl::default();
        assert_eq!(control.state, AssistantState::Idle);
        assert!(!control.muted);

        let events = control.apply(&EngineCommand::SetMuted(true));
        assert!(control.muted);
        assert_eq!(control.state, AssistantState::Muted);
        assert_eq!(
            events,
            vec![EngineEvent::StateChanged(AssistantState::Muted)]
        );

        control.apply(&EngineCommand::ToggleMute);
        assert!(!control.muted);
        assert_eq!(control.state, AssistantState::Idle);

        control.apply(&EngineCommand::SetMuted(false));
        assert!(!control.muted);
        assert_eq!(control.state, AssistantState::Idle);

        let events = control.apply(&EngineCommand::Shutdown);
        assert!(control.shutdown);
        assert!(events.is_empty());
        assert_eq!(control.state, AssistantState::Idle);
    }

    #[test]
    fn transitions_only_emit_on_change() {
        let mut control = EngineControl::default();
        assert!(control.transition(AssistantState::Idle).is_none());
        assert_eq!(
            control.transition(AssistantState::Listening),
            Some(EngineEvent::StateChanged(AssistantState::Listening))
        );
        assert!(control.transition(AssistantState::Listening).is_none());
    }

    #[test]
    fn limiter_uses_configured_limits() {
        let mut limiter = TtsLimiter::new(2, 300);
        assert!(limiter.allow("Первое короткое предложение."));
        assert!(limiter.allow("Второе короткое предложение."));
        assert!(!limiter.allow("Третье предложение."));
    }

    #[test]
    fn detail_request_expands_spoken_budget() {
        assert_eq!(detail_limits("расскажи подробно", 2, 300), (8, 1_200));
        assert_eq!(detail_limits("ПЕРЕЧИСЛИ всё", 2, 300), (8, 1_200));
        assert_eq!(detail_limits("какая погода", 2, 300), (2, 300));
        assert_eq!(detail_limits("подробно", 10, 2_000), (10, 2_000));
    }

    #[test]
    fn appends_optional_user_context() {
        let prompt = with_user_context("base".to_string(), "  мои правила  ", true);
        assert!(prompt.starts_with("base\n\n### ПОЛЬЗОВАТЕЛЬСКИЙ КОНТЕКСТ\n"));
        assert!(prompt.ends_with("мои правила"));
        let prompt_en = with_user_context("base".to_string(), "  my rules  ", false);
        assert!(prompt_en.starts_with("base\n\n### USER CONTEXT\n"));
        assert!(prompt_en.ends_with("my rules"));

        assert_eq!(with_user_context("base".to_string(), "  \n", true), "base");
        assert_eq!(with_user_context("base".to_string(), "  \n", false), "base");
    }

    #[test]
    fn stop_phrases_are_recognized() {
        assert!(is_stop_phrase("стоп"));
        assert!(is_stop_phrase("Stop, please"));
        assert!(is_stop_phrase("хватит"));
        assert!(is_stop_phrase("Javier Stop."));
        assert!(is_stop_phrase("Джарвис, стоп"));
        assert!(is_stop_phrase("Javier stop please"));
        assert!(!is_stop_phrase("включи музыку"));
        assert!(!is_stop_phrase("включи стоп-кран"));
        assert!(!is_stop_phrase("останови музыку"));
    }

    #[test]
    fn self_echo_commands_are_rejected() {
        let spoken = "Всё норм. Норм, значит норм.";
        assert!(is_self_echo_command("Всё норм.", spoken));
        assert!(is_self_echo_command("Норм, значит норм.", spoken));
        assert!(is_self_echo_command("норм", spoken));
        assert!(!is_self_echo_command("Джарвис, скажи который час", spoken));
        assert!(!is_self_echo_command("", spoken));
    }

    #[test]
    fn voice_e2e_requires_actual_audio_playback() {
        assert_eq!(
            voice_e2e_ms(TurnOrigin::Voice, 450, 300, Some(900)),
            Some(1_650)
        );
        assert_eq!(voice_e2e_ms(TurnOrigin::Voice, 450, 300, None), None);
        assert_eq!(voice_e2e_ms(TurnOrigin::Text, 450, 300, Some(900)), None);
    }
}
