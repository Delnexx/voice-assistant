#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use jarvis_rs::config::{LlmProvider, Settings};
use jarvis_rs::engine::LlmTiming;
use jarvis_rs::models::{self, ModelStatus};
use jarvis_rs::pc_control::PcSummary;
use jarvis_rs::tools::SourceLink;
use jarvis_rs::{
    AssistantState, BargeMode, ChatAttachment, Config, EngineCommand, EngineEvent, JarvisEngine,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio::sync::{broadcast, mpsc};

const DEFAULT_HOTKEY: &str = "Ctrl+Shift+Space";
const EVENT_NAME: &str = "jarvis://event";
const MAIN_VISIBILITY_EVENT: &str = "jarvis://main-visibility";
const SETTINGS_CHANGED_EVENT: &str = "jarvis://settings-changed";
const DOWNLOAD_EVENT: &str = "jarvis://download-progress";
const TRANSCRIPT_EVENT: &str = "jarvis://transcript";
const CONFIRM_EVENT: &str = "jarvis://confirm-request";
const AUTOSTART_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE: &str = "JARVIS";

#[derive(Clone, Copy, Default, Serialize)]
struct AudioLevel {
    input: f32,
    output: f32,
}

#[derive(Clone, Serialize, Deserialize)]
struct TranscriptEntry {
    role: String,
    text: String,
    at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<SourceLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<String>,
    /// Human-readable search/tool trace shown under the assistant answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    trace: Vec<String>,
    /// Model reasoning/thinking text captured from streaming deltas.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    reasoning: String,
    /// LLM-only stage timings shown in chat (no STT/TTS metrics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    llm_timing: Option<LlmTiming>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ChatSession {
    id: String,
    title: String,
    created_at: u64,
    updated_at: u64,
    messages: Vec<TranscriptEntry>,
}

#[derive(Clone, Serialize)]
struct ChatSessionSummary {
    id: String,
    title: String,
    created_at: u64,
    updated_at: u64,
    message_count: usize,
    preview: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct ChatHistory {
    #[serde(default)]
    sessions: Vec<ChatSession>,
}

impl ChatHistory {
    fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<ChatHistory>(raw.trim_start_matches('\u{feff}')).ok()
            })
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let payload = serde_json::to_vec_pretty(self)?;
        std::fs::write(&temp, payload)?;
        std::fs::rename(&temp, path)?;
        Ok(())
    }

    fn summaries(&self) -> Vec<ChatSessionSummary> {
        let mut sessions: Vec<&ChatSession> = self.sessions.iter().collect();
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions
            .into_iter()
            .map(|session| {
                let preview = session
                    .messages
                    .last()
                    .map(|message| truncate_text(&message.text.replace(['\n', '\r'], " "), 90))
                    .unwrap_or_default();
                ChatSessionSummary {
                    id: session.id.clone(),
                    title: session.title.clone(),
                    created_at: session.created_at,
                    updated_at: session.updated_at,
                    message_count: session.messages.len(),
                    preview,
                }
            })
            .collect()
    }
}

fn truncate_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

#[derive(Clone, Serialize)]
struct ConfirmRequestView {
    id: String,
    title: String,
    detail: String,
}

#[derive(Deserialize)]
struct ChatAttachmentInput {
    #[serde(default)]
    name: String,
    #[serde(default = "default_attachment_kind")]
    kind: String,
    #[serde(default)]
    data: String,
}

fn default_attachment_kind() -> String {
    "text".to_string()
}

#[derive(Clone, Serialize)]
struct Snapshot {
    state: AssistantState,
    muted: bool,
    barge_mode: BargeMode,
    hotkey: String,
    settings: Settings,
    transcript: Vec<TranscriptEntry>,
    audio_outputs: Vec<AudioOutputView>,
    audio_level: AudioLevel,
    #[serde(skip)]
    pending_sources: Vec<SourceLink>,
    #[serde(skip)]
    pending_trace: Vec<String>,
    #[serde(skip)]
    pending_phases: Vec<String>,
    #[serde(skip)]
    pending_llm_timing: Option<LlmTiming>,
}

impl Snapshot {
    fn new(hotkey: String, config: &Config, settings: Settings) -> Self {
        Self {
            state: AssistantState::Idle,
            muted: false,
            barge_mode: config.voice_barge_mode,
            hotkey,
            settings,
            transcript: Vec::new(),
            audio_outputs: Vec::new(),
            audio_level: AudioLevel::default(),
            pending_sources: Vec::new(),
            pending_trace: Vec::new(),
            pending_phases: Vec::new(),
            pending_llm_timing: None,
        }
    }
}

#[derive(Clone, Serialize)]
struct DownloadProgress {
    id: String,
    downloaded: u64,
    total: u64,
    percent: u8,
    done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Serialize)]
struct AudioOutputView {
    id: String,
    name: String,
    adapter: String,
    is_default: bool,
}

#[derive(Clone, Serialize)]
struct ReminderView {
    id: i64,
    label: String,
    at: String,
    display: String,
}

#[derive(Clone, Serialize)]
struct MemoryView {
    id: i64,
    category: String,
    content: String,
}

#[derive(Clone, Serialize)]
struct ConnectedServiceView {
    name: String,
    enabled: bool,
    command: String,
    args: Vec<String>,
}

#[derive(Deserialize)]
struct McpServiceInput {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Clone, Serialize)]
struct ApiKeyView {
    id: String,
    label: String,
    configured: bool,
    source: String,
    description: String,
}

const API_KEY_DEFS: [(&str, &str, &str, &str); 13] = [
    (
        "opencode",
        "OpenCode Go",
        jarvis_rs::secrets::OPENCODE_API_KEY,
        "Primary JARVIS model",
    ),
    (
        "openai",
        "OpenAI",
        jarvis_rs::secrets::OPENAI_API_KEY,
        "OpenAI models, speech recognition, and TTS",
    ),
    (
        "openrouter",
        "OpenRouter",
        jarvis_rs::secrets::OPENROUTER_API_KEY,
        "Unified access to multiple models",
    ),
    (
        "groq",
        "Groq",
        jarvis_rs::secrets::GROQ_API_KEY,
        "Fast models and speech recognition",
    ),
    (
        "deepseek",
        "DeepSeek",
        jarvis_rs::secrets::DEEPSEEK_API_KEY,
        "DeepSeek models",
    ),
    (
        "gemini",
        "Gemini",
        jarvis_rs::secrets::GEMINI_API_KEY,
        "Google Gemini models",
    ),
    (
        "anthropic",
        "Anthropic",
        jarvis_rs::secrets::ANTHROPIC_API_KEY,
        "Claude models",
    ),
    (
        "elevenlabs",
        "ElevenLabs",
        jarvis_rs::secrets::ELEVENLABS_API_KEY,
        "ElevenLabs voice output",
    ),
    (
        "custom_llm",
        "Custom language model",
        jarvis_rs::secrets::CUSTOM_LLM_API_KEY,
        "Key for your own language-model endpoint",
    ),
    (
        "custom_stt",
        "Custom speech recognition",
        jarvis_rs::secrets::CUSTOM_STT_API_KEY,
        "Key for your own speech-recognition endpoint",
    ),
    (
        "custom_tts",
        "Custom voice output",
        jarvis_rs::secrets::CUSTOM_TTS_API_KEY,
        "Key for your own voice-output endpoint",
    ),
    (
        "tavily",
        "Tavily",
        jarvis_rs::secrets::TAVILY_API_KEY,
        "Primary web search",
    ),
    (
        "brightdata",
        "Bright Data",
        jarvis_rs::secrets::BRIGHTDATA_API_KEY,
        "Fallback web search",
    ),
];

fn api_key_ru(id: &str) -> (&'static str, &'static str) {
    match id {
        "opencode" => ("OpenCode Go", "Основная модель JARVIS"),
        "openai" => ("OpenAI", "Модели, распознавание и озвучка OpenAI"),
        "openrouter" => ("OpenRouter", "Единый доступ к разным моделям"),
        "groq" => ("Groq", "Быстрые модели и распознавание речи"),
        "deepseek" => ("DeepSeek", "Модели DeepSeek"),
        "gemini" => ("Gemini", "Модели Google Gemini"),
        "anthropic" => ("Anthropic", "Модели Claude"),
        "elevenlabs" => ("ElevenLabs", "Озвучка ElevenLabs"),
        "custom_llm" => ("Своя языковая модель", "Ключ для своего адреса языковой модели"),
        "custom_stt" => ("Своё распознавание", "Ключ для своего адреса распознавания речи"),
        "custom_tts" => ("Своя озвучка", "Ключ для своего адреса озвучки"),
        "tavily" => ("Tavily", "Основной поиск в интернете"),
        "brightdata" => ("Bright Data", "Резервный поиск в интернете"),
        _ => ("", ""),
    }
}

struct DesktopState {
    commands: mpsc::UnboundedSender<EngineCommand>,
    snapshot: Mutex<Snapshot>,
    config: Mutex<Config>,
    settings: Mutex<Settings>,
    /// Serializes every read-modify-write of settings/config. All writers must
    /// hold this lock across save/apply so concurrent mutations cannot drop or
    /// overwrite each other.
    settings_write_lock: Mutex<()>,
    active_downloads: Mutex<BTreeSet<String>>,
    tray_mic: Mutex<Option<MenuItem<tauri::Wry>>>,
    tray_mode: Mutex<Option<MenuItem<tauri::Wry>>>,
    tray_island: Mutex<Option<MenuItem<tauri::Wry>>>,
    history: Mutex<ChatHistory>,
    history_path: PathBuf,
    active_session: Mutex<Option<String>>,
    pending_confirmations: Mutex<HashMap<String, tokio::sync::oneshot::Sender<bool>>>,
    confirm_seq: AtomicU64,
}

impl DesktopState {
    fn config(&self) -> Config {
        self.config
            .lock()
            .map(|config| config.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    fn settings(&self) -> Settings {
        self.settings
            .lock()
            .map(|settings| settings.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn push_transcript(
    snapshot: &mut Snapshot,
    role: &str,
    text: &str,
    sources: Vec<SourceLink>,
    attachments: Vec<String>,
    trace: Vec<String>,
    reasoning: String,
    llm_timing: Option<LlmTiming>,
) {
    if text.trim().is_empty() && attachments.is_empty() {
        return;
    }
    snapshot.transcript.push(TranscriptEntry {
        role: role.to_string(),
        text: text.to_string(),
        at: now_ms(),
        sources,
        attachments,
        trace,
        reasoning,
        llm_timing,
    });
    if snapshot.transcript.len() > 500 {
        snapshot.transcript.remove(0);
    }
}

fn tr(ru: String, en: String) -> String {
    if jarvis_rs::config::language_is_russian() {
        ru
    } else {
        en
    }
}

fn tool_started_trace(name: &str, detail: &str) -> Option<String> {
    let detail = detail.trim();
    let line = match name {
        "web_search" => {
            if detail.is_empty() {
                tr("Поиск в интернете".into(), "Searching the web".into())
            } else {
                tr(
                    format!("Ищу в интернете: «{detail}»"),
                    format!("Searching the web: \"{detail}\""),
                )
            }
        }
        "fetch_page" => {
            if detail.is_empty() {
                tr("Читаю страницу".into(), "Reading the page".into())
            } else {
                tr(
                    format!("Читаю страницу: {detail}"),
                    format!("Reading the page: {detail}"),
                )
            }
        }
        "get_weather" => {
            if detail.is_empty() {
                tr("Уточняю погоду".into(), "Checking the weather".into())
            } else {
                tr(
                    format!("Уточняю погоду: {detail}"),
                    format!("Checking the weather: {detail}"),
                )
            }
        }
        "see_screen" => tr("Смотрю на экран".into(), "Looking at the screen".into()),
        "play_music" | "mcp__spotify__play" | "spotify_dj" => {
            if detail.is_empty() {
                tr("Включаю музыку".into(), "Playing music".into())
            } else {
                tr(format!("Включаю: {detail}"), format!("Playing: {detail}"))
            }
        }
        "play_playlist" | "play_playlist_track" | "play_set" => {
            if detail.is_empty() {
                tr("Включаю плейлист".into(), "Starting a set".into())
            } else {
                tr(
                    format!("Включаю плейлист: {detail}"),
                    format!("Starting a set: {detail}"),
                )
            }
        }
        "spotify_control" | "media_control" | "mcp__spotify__control" => {
            if detail.is_empty() {
                tr(
                    "Управляю воспроизведением".into(),
                    "Controlling playback".into(),
                )
            } else {
                tr(
                    format!("Управляю воспроизведением: {detail}"),
                    format!("Controlling playback: {detail}"),
                )
            }
        }
        "spotify_queue" | "mcp__spotify__queue" => {
            tr("Управляю очередью Spotify".into(), "Managing the Spotify queue".into())
        }
        "spotify_devices" | "mcp__spotify__devices" => {
            tr("Проверяю устройства Spotify".into(), "Checking Spotify devices".into())
        }
        "mcp__spotify__search" => {
            if detail.is_empty() {
                tr("Ищу в Spotify".into(), "Searching Spotify".into())
            } else {
                tr(
                    format!("Ищу в Spotify: {detail}"),
                    format!("Searching Spotify: {detail}"),
                )
            }
        }
        "mcp__spotify__status" => {
            tr("Проверяю, что играет в Spotify".into(), "Checking Spotify playback".into())
        }
        "mcp__spotify__playlists" | "mcp__spotify__playlist" => {
            tr("Смотрю плейлисты Spotify".into(), "Looking through Spotify playlists".into())
        }
        "mcp__spotify__whoami" => {
            tr("Проверяю аккаунт Spotify".into(), "Checking the Spotify account".into())
        }
        "open_app" => {
            if detail.is_empty() {
                tr("Открываю приложение".into(), "Opening the app".into())
            } else {
                tr(format!("Открываю: {detail}"), format!("Opening: {detail}"))
            }
        }
        "open_url" => tr("Открываю ссылку".into(), "Opening the link".into()),
        "run_command" => tr("Выполняю команду".into(), "Running the command".into()),
        "read_file" | "write_file" | "list_dir" => {
            tr("Работаю с файлами".into(), "Working with files".into())
        }
        "memory" | "notes" | "timers" => {
            tr("Работаю с памятью и заметками".into(), "Working with memory and notes".into())
        }
        _ => {
            let label = name
                .strip_prefix("mcp__")
                .unwrap_or(name)
                .replace(['_', '-'], " ");
            if detail.is_empty() {
                tr(format!("Выполняю: {label}"), format!("Running: {label}"))
            } else {
                tr(
                    format!("Выполняю: {label} — {detail}"),
                    format!("Running: {label} — {detail}"),
                )
            }
        }
    };
    Some(line)
}

fn clean_tool_summary(summary: &str) -> String {
    let first = summary.lines().next().unwrap_or("").trim();
    if first.ends_with(')')
        && let Some(position) = first.rfind(" (")
        && first[position + 2..first.len() - 1].contains("ms")
    {
        return first[..position].trim().to_string();
    }
    first.to_string()
}

fn tool_finished_trace(name: &str, summary: &str, sources: &[SourceLink]) -> Option<String> {
    let lower = summary.to_lowercase();
    let is_error = lower.contains("ошибка") || lower.contains("error");
    match name {
        "web_search" => {
            if !sources.is_empty() {
                Some(tr(
                    format!("Найдено источников: {}", sources.len()),
                    format!("Sources found: {}", sources.len()),
                ))
            } else if lower.contains("не дал") || lower.contains("no results") {
                Some(tr("Поиск не дал результатов".into(), "No search results".into()))
            } else if is_error {
                Some(tr("Ошибка поиска".into(), "Search error".into()))
            } else {
                None
            }
        }
        "fetch_page" if !is_error => Some(tr("Страница прочитана".into(), "Page read".into())),
        "see_screen" if !is_error => Some(tr(
            "Снимок экрана проанализирован".into(),
            "Screenshot analyzed".into(),
        )),
        "get_weather" if !is_error => Some(tr("Погода получена".into(), "Weather retrieved".into())),
        _ => {
            let clean = clean_tool_summary(summary);
            if clean.is_empty() {
                None
            } else if clean.to_lowercase().starts_with("ошибка")
                || clean.to_lowercase().starts_with("error")
            {
                Some(tr(
                    format!("Ошибка: {}", truncate_text(&clean, 150)),
                    format!("Error: {}", truncate_text(&clean, 150)),
                ))
            } else {
                Some(truncate_text(&clean, 170))
            }
        }
    }
}

fn apply_event(snapshot: &mut Snapshot, event: &EngineEvent) {
    match event {
        EngineEvent::StateChanged(state) => {
            snapshot.state = *state;
            snapshot.muted = *state == AssistantState::Muted;
        }
        EngineEvent::AudioLevel { input, output } => {
            snapshot.audio_level = AudioLevel {
                input: *input,
                output: *output,
            };
        }
        EngineEvent::Transcript {
            text, attachments, ..
        } => {
            snapshot.pending_sources.clear();
            snapshot.pending_trace.clear();
            snapshot.pending_phases.clear();
            snapshot.pending_llm_timing = None;
            push_transcript(
                snapshot,
                "user",
                text,
                Vec::new(),
                attachments.clone(),
                Vec::new(),
                String::new(),
                None,
            );
        }
        EngineEvent::TurnPerf(metrics) => {
            let timing = metrics.llm_timing();
            snapshot.pending_llm_timing = (!timing.rounds.is_empty()).then_some(timing);
        }
        EngineEvent::AssistantReply {
            text, reasoning, ..
        } => {
            let sources = std::mem::take(&mut snapshot.pending_sources);
            let trace = std::mem::take(&mut snapshot.pending_trace);
            let _ = std::mem::take(&mut snapshot.pending_phases);
            let llm_timing = snapshot.pending_llm_timing.take();
            push_transcript(
                snapshot,
                "assistant",
                text,
                sources,
                Vec::new(),
                trace,
                reasoning.clone(),
                llm_timing,
            );
        }
        EngineEvent::Status { label, detail } => {
            if !label.trim().is_empty() {
                let step = if detail.trim().is_empty() {
                    label.trim().to_string()
                } else {
                    format!("{}: {}", label.trim(), detail.trim())
                };
                if snapshot.pending_phases.last() != Some(&step) {
                    snapshot.pending_phases.push(step);
                }
            }
        }
        EngineEvent::ToolStarted { name, detail } => {
            if let Some(step) = tool_started_trace(name, detail) {
                snapshot.pending_trace.push(step);
            }
        }
        EngineEvent::ToolFinished {
            name,
            summary,
            sources,
        } => {
            if name == "web_search" {
                for source in sources {
                    if !snapshot
                        .pending_sources
                        .iter()
                        .any(|known| known.url == source.url)
                    {
                        snapshot.pending_sources.push(source.clone());
                    }
                }
            }
            if let Some(step) = tool_finished_trace(name, summary, sources) {
                snapshot.pending_trace.push(step);
            }
        }
        EngineEvent::BargeModeChanged(mode) => snapshot.barge_mode = *mode,
        EngineEvent::TtsVolumeChanged(_) => {}
        // Technical diagnostics stay out of the human-facing transcript; the
        // UI maps live errors to friendly notices instead.
        EngineEvent::Error(_) => {
            snapshot.pending_sources.clear();
            snapshot.pending_trace.clear();
            snapshot.pending_phases.clear();
            snapshot.pending_llm_timing = None;
        }
        _ => {}
    }
}

fn record_history_event(app: &AppHandle, event: &EngineEvent) {
    if !matches!(
        event,
        EngineEvent::Transcript { .. } | EngineEvent::AssistantReply { .. }
    ) {
        return;
    }
    let state = app.state::<DesktopState>();
    let entry = {
        let Ok(snapshot) = state.snapshot.lock() else {
            return;
        };
        let Some(last) = snapshot.transcript.last().cloned() else {
            return;
        };
        last
    };
    let mut active = match state.active_session.lock() {
        Ok(active) => active,
        Err(_) => return,
    };
    let mut history = match state.history.lock() {
        Ok(history) => history,
        Err(_) => return,
    };
    let session_id = active
        .get_or_insert_with(|| format!("chat-{}", now_ms()))
        .clone();
    let session = match history.sessions.iter_mut().find(|s| s.id == session_id) {
        Some(session) => session,
        None => {
            let title = if entry.role == "user" {
                let title = truncate_text(entry.text.replace(['\n', '\r'], " ").trim(), 44);
                if title.is_empty() {
                    tr("Диалог с вложением".into(), "Conversation with attachment".into())
                } else {
                    title
                }
            } else {
                tr("Новый диалог".into(), "New chat".into())
            };
            history.sessions.push(ChatSession {
                id: session_id,
                title,
                created_at: entry.at,
                updated_at: entry.at,
                messages: Vec::new(),
            });
            history.sessions.last_mut().expect("just pushed")
        }
    };
    let duplicate = session.messages.last().is_some_and(|last| {
        last.at == entry.at && last.role == entry.role && last.text == entry.text
    });
    if !duplicate {
        session.messages.push(entry);
        if session.messages.len() > 500 {
            session.messages.remove(0);
        }
        session.updated_at = now_ms();
        if (session.title == "Новый диалог" || session.title == "New chat")
            && session.messages.len() == 1
            && let Some(first) = session.messages.first()
        {
            let title = truncate_text(first.text.replace(['\n', '\r'], " ").trim(), 44);
            if !title.is_empty() {
                session.title = title;
            }
        }
    }
    let snapshot_history = history.clone();
    let path = state.history_path.clone();
    drop(history);
    drop(active);
    if let Err(err) = snapshot_history.save(&path) {
        eprintln!("chat history save: {err:#}");
    }
}

fn island_visible(app: &AppHandle) -> bool {
    app.get_webview_window("island")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(false)
}

fn update_island_tray_label(app: &AppHandle, visible: bool) {
    let state = app.state::<DesktopState>();
    if let Ok(item) = state.tray_island.lock()
        && let Some(item) = item.as_ref()
    {
        let _ = item.set_text(if visible {
            tr("Скрыть островок".into(), "Hide island".into())
        } else {
            tr("Показать островок".into(), "Show island".into())
        });
    }
}

fn apply_island_visibility(app: &AppHandle, visible: bool) -> Result<(), String> {
    let window = app
        .get_webview_window("island")
        .ok_or_else(|| "island window not found".to_string())?;
    if visible {
        window.show().map_err(|err| err.to_string())?;
    } else {
        window.hide().map_err(|err| err.to_string())?;
    }
    update_island_tray_label(app, visible);
    Ok(())
}

fn sync_tray_labels(app: &AppHandle) {
    let state = app.state::<DesktopState>();
    let (muted, mode) = {
        let Ok(snapshot) = state.snapshot.lock() else {
            return;
        };
        (snapshot.muted, snapshot.barge_mode)
    };
    if let Ok(item) = state.tray_mic.lock()
        && let Some(item) = item.as_ref()
    {
        let _ = item.set_text(if muted {
            tr("Включить микрофон".into(), "Resume microphone".into())
        } else {
            tr("Пауза микрофона".into(), "Pause microphone".into())
        });
    }
    if let Ok(item) = state.tray_mode.lock()
        && let Some(item) = item.as_ref()
    {
        let _ = item.set_text(match mode {
            BargeMode::Classic => tr("Режим: Обычный".into(), "Mode: Classic".into()),
            BargeMode::Live => tr("Режим: Живой диалог".into(), "Mode: Live conversation".into()),
        });
    }
    update_island_tray_label(app, island_visible(app));
}

fn load_env() {
    let env_file = jarvis_rs::config::resolve_runtime_path(".env");
    if env_file.exists()
        && let Err(err) = dotenvy::from_path_override(&env_file)
    {
        eprintln!(
            "warning: не удалось загрузить {}: {err}",
            env_file.display()
        );
    }
}

#[cfg(windows)]
fn show_fatal_error(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_fatal_error(title: &str, message: &str) {
    eprintln!("{title}: {message}");
}

fn preflight_startup() -> Result<()> {
    let config = Config::from_env()?;
    if jarvis_rs::memory::global().is_none() {
        jarvis_rs::memory::init_global(&config.db_path)?;
    }
    Ok(())
}

fn start_engine(app: AppHandle, hotkey: String) -> Result<()> {
    let config = Config::from_env()?;
    let handle = tauri::async_runtime::block_on(async { JarvisEngine::start(config.clone()) })?;
    let commands = handle.command_sender();
    let mut events = handle.subscribe();
    drop(handle);

    let mut settings = Settings::from_config(&config);
    if settings.system.hotkey == DEFAULT_HOTKEY
        && !hotkey.trim().is_empty()
        && hotkey != DEFAULT_HOTKEY
    {
        settings.system.hotkey = hotkey.clone();
    }
    let effective_hotkey = settings.system.hotkey.clone();
    let history_path = config.db_path.with_file_name("chat_history.json");
    let history = ChatHistory::load(&history_path);
    let state = DesktopState {
        commands,
        snapshot: Mutex::new(Snapshot::new(effective_hotkey, &config, settings.clone())),
        config: Mutex::new(config),
        settings: Mutex::new(settings),
        settings_write_lock: Mutex::new(()),
        active_downloads: Mutex::new(BTreeSet::new()),
        tray_mic: Mutex::new(None),
        tray_mode: Mutex::new(None),
        tray_island: Mutex::new(None),
        history: Mutex::new(history),
        history_path,
        active_session: Mutex::new(None),
        pending_confirmations: Mutex::new(HashMap::new()),
        confirm_seq: AtomicU64::new(0),
    };
    app.manage(state);

    let app_for_events = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    {
                        let state = app_for_events.state::<DesktopState>();
                        if let Ok(mut snapshot) = state.snapshot.lock() {
                            apply_event(&mut snapshot, &event);
                        }
                    }
                    record_history_event(&app_for_events, &event);
                    if let EngineEvent::TurnPerf(metrics) = &event {
                        eprintln!("{}", metrics.perf_line());
                    }
                    let _ = app_for_events.emit(EVENT_NAME, &event);
                    if matches!(
                        event,
                        EngineEvent::StateChanged(_) | EngineEvent::BargeModeChanged(_)
                    ) {
                        sync_tray_labels(&app_for_events);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    Ok(())
}

/// Read-modify-write of the settings store under one process-wide critical
/// section. This is intentionally synchronous: call it from
/// `spawn_blocking`/sync commands/tray handlers, never directly on an async
/// task.
fn persist_settings(
    state: &DesktopState,
    mutate: impl FnOnce(&mut Settings),
) -> Result<(Settings, Settings), String> {
    let _write_guard = state
        .settings_write_lock
        .lock()
        .map_err(|_| "settings write lock poisoned".to_string())?;
    let old = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    let mut next = old.clone();
    mutate(&mut next);
    next = next.normalized();
    let path = state
        .config
        .lock()
        .map_err(|_| "config lock poisoned".to_string())?
        .settings_path
        .clone();
    next.save(&path).map_err(|err| format!("{err:#}"))?;

    {
        let mut config = state
            .config
            .lock()
            .map_err(|_| "config lock poisoned".to_string())?;
        config.apply_settings(&next);
    }
    *state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())? = next.clone();
    if let Ok(mut snapshot) = state.snapshot.lock() {
        snapshot.settings = next.clone();
        snapshot.barge_mode = next.barge_mode;
    }
    Ok((old, next))
}

/// Re-resolve DPAPI/env keys and model paths from the current settings without
/// writing the settings file. The write lock keeps this consistent with any
/// concurrent save.
fn reapply_config_from_settings(state: &DesktopState) -> Result<Settings, String> {
    let _write_guard = state
        .settings_write_lock
        .lock()
        .map_err(|_| "settings write lock poisoned".to_string())?;
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    state
        .config
        .lock()
        .map_err(|_| "config lock poisoned".to_string())?
        .apply_settings(&settings);
    Ok(settings)
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        let _ = app.emit(MAIN_VISIBILITY_EVENT, true);
    }
}

fn toggle_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let visible = window.is_visible().unwrap_or(false);
        let minimized = window.is_minimized().unwrap_or(false);
        if visible && !minimized {
            let _ = window.hide();
            let _ = app.emit(MAIN_VISIBILITY_EVENT, false);
        } else {
            show_main(app);
        }
    }
}

fn setup_windows(app: &mut tauri::App) -> tauri::Result<()> {
    if let Some(main) = app.get_webview_window("main") {
        let main_for_close = main.clone();
        let app_for_close = app.handle().clone();
        main.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                let close_to_tray = app_for_close
                    .try_state::<DesktopState>()
                    .map(|state| state.settings().system.close_to_tray)
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    let _ = main_for_close.hide();
                    let _ = app_for_close.emit(MAIN_VISIBILITY_EVENT, false);
                } else {
                    if let Some(state) = app_for_close.try_state::<DesktopState>() {
                        let _ = state.commands.send(EngineCommand::Shutdown);
                    }
                    app_for_close.exit(0);
                }
            }
            tauri::WindowEvent::Focused(true) => {
                if main_for_close.is_visible().unwrap_or(false) {
                    let _ = app_for_close.emit(MAIN_VISIBILITY_EVENT, true);
                }
            }
            _ => {}
        });
    }

    if let Some(island) = app.get_webview_window("island")
        && let Ok(Some(monitor)) = island.primary_monitor()
    {
        let scale = monitor.scale_factor();
        let width = (280.0 * scale) as i32;
        let origin = monitor.position();
        let x = origin.x + ((monitor.size().width as i32 - width) / 2).max(0);
        let y = origin.y + (12.0 * scale) as i32;
        let _ = island.set_position(tauri::PhysicalPosition::new(x, y));
    }

    Ok(())
}

fn setup_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let open_text = tr("Открыть JARVIS".into(), "Open JARVIS".into());
    let mic_text = tr("Пауза микрофона".into(), "Pause microphone".into());
    let mode_text = tr("Режим: Обычный".into(), "Mode: Classic".into());
    let island_text = if island_visible(app.handle()) {
        tr("Скрыть островок".into(), "Hide island".into())
    } else {
        tr("Показать островок".into(), "Show island".into())
    };
    let quit_text = tr("Выход".into(), "Quit".into());
    let open = MenuItem::with_id(app, "open", open_text, true, None::<&str>)?;
    let mic = MenuItem::with_id(app, "mic", mic_text, true, None::<&str>)?;
    let mode = MenuItem::with_id(app, "mode", mode_text, true, None::<&str>)?;
    let island = MenuItem::with_id(app, "island", island_text, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", quit_text, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &mic, &mode, &island, &quit])?;

    {
        let state = app.state::<DesktopState>();
        if let Ok(mut slot) = state.tray_mic.lock() {
            *slot = Some(mic.clone());
        }
        if let Ok(mut slot) = state.tray_mode.lock() {
            *slot = Some(mode.clone());
        }
        if let Ok(mut slot) = state.tray_island.lock() {
            *slot = Some(island.clone());
        }
    }

    let mic_event = mic.clone();
    let mode_event = mode.clone();
    let mut builder = TrayIconBuilder::with_id("jarvis-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("JARVIS")
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "mic" => {
                let state = app.state::<DesktopState>();
                let muted = {
                    let Ok(mut snapshot) = state.snapshot.lock() else {
                        return;
                    };
                    snapshot.muted = !snapshot.muted;
                    let _ = state.commands.send(EngineCommand::SetMuted(snapshot.muted));
                    snapshot.muted
                };
                let _ = mic_event.set_text(if muted {
                    tr("Включить микрофон".into(), "Resume microphone".into())
                } else {
                    tr("Пауза микрофона".into(), "Pause microphone".into())
                });
            }
            "mode" => {
                let state = app.state::<DesktopState>();
                let mode = {
                    let Ok(snapshot) = state.snapshot.lock() else {
                        return;
                    };
                    match snapshot.barge_mode {
                        BargeMode::Classic => BargeMode::Live,
                        BargeMode::Live => BargeMode::Classic,
                    }
                };
                match persist_settings(&state, |settings| settings.barge_mode = mode) {
                    Ok((_, saved)) => {
                        let _ = state.commands.send(EngineCommand::SetBargeMode(mode));
                        let _ = app.emit(SETTINGS_CHANGED_EVENT, saved);
                        let _ = mode_event.set_text(match mode {
                            BargeMode::Classic => tr("Режим: Обычный".into(), "Mode: Classic".into()),
                            BargeMode::Live => tr("Режим: Живой диалог".into(), "Mode: Live conversation".into()),
                        });
                    }
                    Err(err) => eprintln!("settings: {err}"),
                }
            }
            "island" => {
                let visible = !island_visible(app);
                if apply_island_visibility(app, visible).is_ok() {
                    let state = app.state::<DesktopState>();
                    match persist_settings(&state, |settings| {
                        settings.island_mode = if visible {
                            jarvis_rs::config::IslandMode::Always
                        } else {
                            jarvis_rs::config::IslandMode::Hidden
                        };
                    }) {
                        Ok((_, saved)) => {
                            let _ = app.emit(SETTINGS_CHANGED_EVENT, saved);
                        }
                        Err(err) => eprintln!("settings: {err}"),
                    }
                }
            }
            "quit" => {
                let state = app.state::<DesktopState>();
                let _ = state.commands.send(EngineCommand::Shutdown);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    sync_tray_labels(app.handle());
    Ok(())
}

fn refresh_global_shortcuts(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let manager = app.global_shortcut();
    let _ = manager.unregister_all();
    let register_one = |raw: &str| -> Result<(), String> {
        let shortcut = raw
            .trim()
            .parse::<Shortcut>()
            .map_err(|_| format!("Некорректное сочетание клавиш: {raw}"))?;
        manager
            .register(shortcut)
            .map_err(|err| format!("Не удалось назначить {raw}: {err}"))
    };
    register_one(&settings.system.hotkey)?;
    if settings.input.activation_mode == "push_to_talk" {
        let ptt = settings.input.push_to_talk_key.trim();
        if !ptt.is_empty() && !ptt.eq_ignore_ascii_case(settings.system.hotkey.trim())
            && let Err(err) = register_one(ptt)
        {
            eprintln!("PUSH_TO_TALK_KEY: {err}");
        }
    }
    Ok(())
}

fn handle_global_shortcut(app: &AppHandle, shortcut: &Shortcut) {
    let state = app.state::<DesktopState>();
    let settings = state.settings();
    let ptt = settings.input.activation_mode == "push_to_talk"
        && !settings
            .input
            .push_to_talk_key
            .trim()
            .eq_ignore_ascii_case(settings.system.hotkey.trim())
        && settings
            .input
            .push_to_talk_key
            .trim()
            .parse::<Shortcut>()
            .ok()
            .as_ref()
            == Some(shortcut);
    if ptt {
        let muted = state
            .snapshot
            .lock()
            .map(|snapshot| snapshot.muted)
            .unwrap_or(false);
        if !muted {
            let _ = state.commands.send(EngineCommand::TriggerListen);
        }
        return;
    }
    handle_hotkey(app);
}

fn handle_hotkey(app: &AppHandle) {
    let state = app.state::<DesktopState>();
    let assistant_state = state
        .snapshot
        .lock()
        .map(|snapshot| snapshot.state)
        .unwrap_or(AssistantState::Idle);
    if matches!(
        assistant_state,
        AssistantState::Listening | AssistantState::Thinking | AssistantState::Speaking
    ) {
        let _ = state.commands.send(EngineCommand::InterruptSpeech);
        show_main(app);
    } else {
        toggle_main(app);
    }
}

fn outputs(cfg: &Config) -> Result<Vec<AudioOutputView>> {
    Ok(jarvis_rs::audio_output::list(cfg)?
        .into_iter()
        .map(|device| AudioOutputView {
            id: device.friendly_id,
            name: device.name,
            adapter: device.adapter,
            is_default: device.is_default,
        })
        .collect())
}

#[tauri::command]
async fn get_initial_state(app: AppHandle) -> Result<Snapshot, String> {
    // Tauri creates config windows before the user setup callback runs, so the
    // bundled release frontend can call this before `DesktopState` is managed.
    // Wait briefly for engine startup instead of panicking in the State
    // extractor. Keep this command in-memory: the main window loads audio
    // devices separately after the first paint.
    for _ in 0..40 {
        if let Some(state) = app.try_state::<DesktopState>() {
            return state
                .snapshot
                .lock()
                .map(|snapshot| snapshot.clone())
                .map_err(|_| "snapshot lock poisoned".to_string());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("JARVIS is still starting".to_string())
}

#[tauri::command]
async fn list_audio_outputs(
    state: State<'_, DesktopState>,
) -> Result<Vec<AudioOutputView>, String> {
    let cfg = state.config();
    tauri::async_runtime::spawn_blocking(move || outputs(&cfg))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn set_audio_output(
    app: AppHandle,
    state: State<'_, DesktopState>,
    device: String,
    target: Option<String>,
) -> Result<String, String> {
    let cfg = state.config();
    let target = target.unwrap_or_else(|| "system".to_string());
    let device_for_set = device.clone();
    let target_for_set = target.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        jarvis_rs::audio_output::set(&cfg, &target_for_set, &device_for_set)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("{err:#}"))?;

    if target == "system" {
        let app_for_save = app.clone();
        let device_for_save = device.clone();
        let saved = tauri::async_runtime::spawn_blocking(move || {
            let Some(state) = app_for_save.try_state::<DesktopState>() else {
                return Err("JARVIS is still starting".to_string());
            };
            persist_settings(&state, |settings| {
                settings.preferred_output_device = Some(device_for_save);
            })
            .map(|(_, settings)| settings)
        })
        .await
        .map_err(|err| err.to_string())??;
        let _ = app.emit(SETTINGS_CHANGED_EVENT, saved);
    }
    Ok(result)
}

#[tauri::command]
async fn list_audio_inputs() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        jarvis_rs::audio::list_input_devices().map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
fn send_ask(
    state: State<'_, DesktopState>,
    text: String,
    attachments: Option<Vec<ChatAttachmentInput>>,
) -> Result<(), String> {
    let mut converted = Vec::new();
    for input in attachments.unwrap_or_default().into_iter().take(6) {
        let name = if input.name.trim().is_empty() {
            "вложение".to_string()
        } else {
            input.name.trim().chars().take(160).collect()
        };
        let kind = if input.kind.eq_ignore_ascii_case("image") {
            "image"
        } else {
            "text"
        };
        let limit = if kind == "image" { 12_000_000 } else { 400_000 };
        if input.data.len() > limit {
            return Err(format!("Вложение «{name}» слишком большое."));
        }
        converted.push(ChatAttachment {
            name,
            kind: kind.to_string(),
            data: input.data,
        });
    }
    if text.trim().is_empty() && converted.is_empty() {
        return Err("empty text".to_string());
    }
    state
        .commands
        .send(EngineCommand::SubmitText {
            text,
            speak: true,
            attachments: converted,
        })
        .map_err(|_| "engine is not running".to_string())
}

#[tauri::command]
fn interrupt_turn(state: State<'_, DesktopState>) -> Result<(), String> {
    state
        .commands
        .send(EngineCommand::InterruptSpeech)
        .map_err(|_| "engine is not running".to_string())
}

#[tauri::command]
async fn open_source(url: String) -> Result<(), String> {
    jarvis_rs::tools::open_external_url(&url)
        .await
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
fn set_muted(state: State<'_, DesktopState>, muted: bool) -> Result<(), String> {
    if let Ok(mut snapshot) = state.snapshot.lock() {
        snapshot.muted = muted;
    }
    state
        .commands
        .send(EngineCommand::SetMuted(muted))
        .map_err(|_| "engine is not running".to_string())
}

fn tts_percent(volume: f32) -> u8 {
    if volume.is_finite() {
        (volume.clamp(0.0, 1.0) * 100.0).round() as u8
    } else {
        100
    }
}

fn tts_unit(percent: u8) -> f32 {
    percent.min(100) as f32 / 100.0
}

#[tauri::command]
async fn get_output_volume(
    state: State<'_, DesktopState>,
    device: Option<String>,
) -> Result<u8, String> {
    let cfg = state.config();
    tauri::async_runtime::spawn_blocking(move || {
        jarvis_rs::audio_output::get_volume(&cfg, device.as_deref())
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn set_output_volume(
    state: State<'_, DesktopState>,
    value: u8,
    device: Option<String>,
    target: Option<String>,
) -> Result<String, String> {
    let cfg = state.config();
    let target = target.unwrap_or_else(|| "system".to_string());
    tauri::async_runtime::spawn_blocking(move || {
        jarvis_rs::audio_output::set_volume(&cfg, &target, device.as_deref(), value)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
fn get_tts_volume() -> u8 {
    tts_percent(jarvis_rs::tts::volume())
}

#[tauri::command]
async fn set_tts_volume(
    app: AppHandle,
    state: State<'_, DesktopState>,
    value: u8,
) -> Result<(), String> {
    let volume = tts_unit(value);
    let app_for_save = app.clone();
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_save.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        persist_settings(&state, |settings| {
            settings.tts.volume = value.min(100);
        })
        .map(|(_, settings)| settings)
    })
    .await
    .map_err(|err| err.to_string())??;
    jarvis_rs::tts::set_volume(volume);
    state
        .commands
        .send(EngineCommand::SetTtsVolume(volume))
        .map_err(|_| "engine is not running".to_string())?;
    let _ = app.emit(SETTINGS_CHANGED_EVENT, saved);
    Ok(())
}

#[tauri::command]
fn set_island_visible(app: AppHandle, visible: bool) -> Result<(), String> {
    apply_island_visibility(&app, visible)
}

#[tauri::command]
fn is_island_visible(app: AppHandle) -> bool {
    island_visible(&app)
}

#[tauri::command]
async fn set_barge_mode(
    app: AppHandle,
    state: State<'_, DesktopState>,
    mode: BargeMode,
) -> Result<(), String> {
    let app_for_save = app.clone();
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_save.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        persist_settings(&state, |settings| settings.barge_mode = mode)
            .map(|(_, settings)| settings)
    })
    .await
    .map_err(|err| err.to_string())??;
    state
        .commands
        .send(EngineCommand::SetBargeMode(mode))
        .map_err(|_| "engine is not running".to_string())?;
    let _ = app.emit(SETTINGS_CHANGED_EVENT, saved);
    Ok(())
}

fn human_reminder_time(value: &str) -> String {
    let mut parts = value.split(['-', ' ', ':']);
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute)) = (
        parts.next().and_then(|part| part.parse::<u32>().ok()),
        parts.next().and_then(|part| part.parse::<usize>().ok()),
        parts.next().and_then(|part| part.parse::<u32>().ok()),
        parts.next().and_then(|part| part.parse::<u32>().ok()),
        parts.next().and_then(|part| part.parse::<u32>().ok()),
    ) else {
        return value.to_string();
    };
    const MONTHS: [&str; 12] = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let Some(month) = month.checked_sub(1).and_then(|index| MONTHS.get(index)) else {
        return value.to_string();
    };
    format!("{day} {month} {year}, {hour:02}:{minute:02}")
}

#[tauri::command]
async fn list_reminders() -> Result<Vec<ReminderView>, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<Vec<ReminderView>, String> {
        let store =
            jarvis_rs::memory::global().ok_or_else(|| "Память ещё не готова.".to_string())?;
        let reminders = store.list_reminders().map_err(|err| format!("{err:#}"))?;
        Ok(reminders
            .into_iter()
            .map(|reminder| {
                let at = reminder.local_time();
                ReminderView {
                    id: reminder.id,
                    label: reminder.label,
                    display: human_reminder_time(&at),
                    at,
                }
            })
            .collect())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn delete_reminder(id: i64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let store =
            jarvis_rs::memory::global().ok_or_else(|| "Память ещё не готова.".to_string())?;
        store
            .cancel_reminder(id)
            .map(|_| ())
            .map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn list_memories() -> Result<Vec<MemoryView>, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<Vec<MemoryView>, String> {
        let store =
            jarvis_rs::memory::global().ok_or_else(|| "Память ещё не готова.".to_string())?;
        let memories = store.list_memories(50).map_err(|err| format!("{err:#}"))?;
        Ok(memories
            .into_iter()
            .map(|memory| MemoryView {
                id: memory.id,
                category: memory.category,
                content: memory.content,
            })
            .collect())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn delete_memory(id: i64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let store =
            jarvis_rs::memory::global().ok_or_else(|| "Память ещё не готова.".to_string())?;
        store
            .delete_memory(id)
            .map(|_| ())
            .map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn clear_memories() -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<usize, String> {
        let store =
            jarvis_rs::memory::global().ok_or_else(|| "Память ещё не готова.".to_string())?;
        let mut removed = 0usize;
        for _ in 0..200 {
            let items = store.list_memories(50).map_err(|err| format!("{err:#}"))?;
            if items.is_empty() {
                break;
            }
            for item in items {
                if store
                    .delete_memory(item.id)
                    .map_err(|err| format!("{err:#}"))?
                {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn get_pc_summary() -> Result<PcSummary, String> {
    tauri::async_runtime::spawn_blocking(jarvis_rs::pc_control::summary)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn rescan_pc_map() -> Result<PcSummary, String> {
    tauri::async_runtime::spawn_blocking(|| {
        jarvis_rs::pc_control::rescan_pc_map().map_err(|err| format!("{err:#}"))?;
        Ok(jarvis_rs::pc_control::summary())
    })
    .await
    .map_err(|err| err.to_string())?
}

fn mcp_path() -> PathBuf {
    jarvis_rs::config::resolve_runtime_path("mcp.json")
}

#[derive(Clone, Default)]
struct McpServiceDetails {
    enabled: bool,
    command: String,
    args: Vec<String>,
}

fn mcp_services(root: &Value) -> BTreeMap<String, McpServiceDetails> {
    let mut services: BTreeMap<String, McpServiceDetails> = BTreeMap::new();
    for section in ["servers", "mcpServers"] {
        let Some(servers) = root.get(section).and_then(Value::as_object) else {
            continue;
        };
        for (name, server) in servers {
            let enabled = !server
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let command = server
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = server
                .get("args")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            services
                .entry(name.clone())
                .and_modify(|current| {
                    current.enabled = current.enabled && enabled;
                    if current.command.is_empty() {
                        current.command = command.clone();
                        current.args = args.clone();
                    }
                })
                .or_insert(McpServiceDetails {
                    enabled,
                    command,
                    args,
                });
        }
    }
    services
}

fn read_mcp_root(path: &Path) -> Result<Value, String> {
    if !path.exists() {
        return Ok(json!({ "servers": {} }));
    }
    let raw = std::fs::read_to_string(path).map_err(|err| format!("{err:#}"))?;
    let root: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| "Не удалось прочитать mcp.json.".to_string())?;
    if !root.is_object() {
        return Err("mcp.json должен содержать JSON-объект.".to_string());
    }
    Ok(root)
}

fn write_mcp_root(path: &Path, root: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| format!("{err:#}"))?;
    }
    let serialized = serde_json::to_string_pretty(root).map_err(|err| format!("{err:#}"))? + "\n";
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temp, serialized).map_err(|err| format!("{err:#}"))?;
    std::fs::rename(&temp, path).map_err(|err| format!("{err:#}"))?;
    Ok(())
}

fn active_mcp_section<'a>(
    root: &'a mut serde_json::Map<String, Value>,
) -> Result<&'a mut serde_json::Map<String, Value>, String> {
    for section in ["servers", "mcpServers"] {
        if root.get(section).and_then(Value::as_object).is_some() {
            return root
                .get_mut(section)
                .and_then(Value::as_object_mut)
                .ok_or_else(|| "Не удалось прочитать раздел сервисов.".to_string());
        }
    }
    root.insert("servers".to_string(), json!({}));
    root.get_mut("servers")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "Не удалось создать раздел сервисов.".to_string())
}

#[tauri::command]
async fn list_connected_services() -> Result<Vec<ConnectedServiceView>, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<Vec<ConnectedServiceView>, String> {
        let path = mcp_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let root = read_mcp_root(&path)?;
        Ok(mcp_services(&root)
            .into_iter()
            .map(|(name, details)| ConnectedServiceView {
                name,
                enabled: details.enabled,
                command: details.command,
                args: details.args,
            })
            .collect())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn set_service_enabled(name: String, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let path = mcp_path();
        if !path.exists() {
            return Err("Настройки сервисов ещё не созданы.".to_string());
        }
        let mut root = read_mcp_root(&path)?;
        let Some(root_object) = root.as_object_mut() else {
            return Err("Не удалось прочитать настройки сервисов.".to_string());
        };
        let mut changed = false;
        for section in ["servers", "mcpServers"] {
            let Some(servers) = root_object.get_mut(section).and_then(Value::as_object_mut)
            else {
                continue;
            };
            let Some(server) = servers.get_mut(&name).and_then(Value::as_object_mut) else {
                continue;
            };
            if enabled {
                server.remove("disabled");
            } else {
                server.insert("disabled".to_string(), Value::Bool(true));
            }
            changed = true;
        }
        if !changed {
            return Err("Сервис не найден.".to_string());
        }
        write_mcp_root(&path, &root)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn add_mcp_service(input: McpServiceInput) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err("Укажите имя MCP-сервера.".to_string());
        }
        if name.len() > 64
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        {
            return Err(
                "Имя может содержать только латинские буквы, цифры, «_», «-» и «.»."
                    .to_string(),
            );
        }
        let command = input.command.trim();
        if command.is_empty() {
            return Err("Укажите команду запуска MCP-сервера.".to_string());
        }
        let path = mcp_path();
        let mut root = read_mcp_root(&path)?;
        let Some(root_object) = root.as_object_mut() else {
            return Err("Не удалось прочитать mcp.json.".to_string());
        };
        let servers = active_mcp_section(root_object)?;
        let mut server = serde_json::Map::new();
        server.insert("command".to_string(), json!(command));
        let args: Vec<String> = input
            .args
            .into_iter()
            .map(|arg| arg.trim().to_string())
            .filter(|arg| !arg.is_empty())
            .collect();
        if !args.is_empty() {
            server.insert("args".to_string(), json!(args));
        }
        let mut env = serde_json::Map::new();
        for (key, value) in input.env {
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            if !key
                .chars()
                .enumerate()
                .all(|(index, ch)| ch.is_ascii_alphanumeric() || ch == '_' && index > 0)
                || key.chars().next().is_some_and(|ch| ch.is_ascii_digit())
            {
                return Err(format!("Некорректное имя переменной окружения: {key}"));
            }
            env.insert(key.to_string(), Value::String(value));
        }
        if !env.is_empty() {
            server.insert("env".to_string(), Value::Object(env));
        }
        servers.insert(name.to_string(), Value::Object(server));
        write_mcp_root(&path, &root)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn remove_mcp_service(name: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let path = mcp_path();
        let mut root = read_mcp_root(&path)?;
        let Some(root_object) = root.as_object_mut() else {
            return Err("Не удалось прочитать mcp.json.".to_string());
        };
        let mut removed = false;
        for section in ["servers", "mcpServers"] {
            if let Some(servers) = root_object.get_mut(section).and_then(Value::as_object_mut) {
                removed |= servers.remove(&name).is_some();
            }
        }
        if !removed {
            return Err("Сервис не найден.".to_string());
        }
        write_mcp_root(&path, &root)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn search_mcp_catalog(query: String) -> Result<Vec<jarvis_rs::mcp_catalog::McpCatalogEntry>, String> {
    jarvis_rs::mcp_catalog::search(&query)
        .await
        .map_err(|err| format!("{err:#}"))
}

fn setup_confirm_bridge(app: &AppHandle) {
    let app = app.clone();
    jarvis_rs::confirm::set_handler(std::sync::Arc::new(move |title, detail| {
        let app = app.clone();
        Box::pin(async move {
            let Some(state) = app.try_state::<DesktopState>() else {
                return false;
            };
            let id = format!("confirm-{}", state.confirm_seq.fetch_add(1, Ordering::Relaxed));
            let (tx, rx) = tokio::sync::oneshot::channel();
            if let Ok(mut pending) = state.pending_confirmations.lock() {
                pending.insert(id.clone(), tx);
            } else {
                return false;
            }
            let _ = app.emit(
                CONFIRM_EVENT,
                ConfirmRequestView {
                    id: id.clone(),
                    title,
                    detail,
                },
            );
            match tokio::time::timeout(Duration::from_secs(120), rx).await {
                Ok(Ok(approved)) => approved,
                _ => {
                    if let Ok(mut pending) = state.pending_confirmations.lock() {
                        pending.remove(&id);
                    }
                    false
                }
            }
        })
    }));
}

#[tauri::command]
fn resolve_confirmation(
    state: State<'_, DesktopState>,
    id: String,
    approved: bool,
) -> Result<(), String> {
    let sender = state
        .pending_confirmations
        .lock()
        .map_err(|_| "confirmation lock poisoned".to_string())?
        .remove(&id);
    match sender {
        Some(sender) => {
            let _ = sender.send(approved);
            Ok(())
        }
        None => Err("Запрос подтверждения уже неактуален.".to_string()),
    }
}

#[tauri::command]
fn list_chat_sessions(state: State<'_, DesktopState>) -> Result<Vec<ChatSessionSummary>, String> {
    let history = state
        .history
        .lock()
        .map_err(|_| "history lock poisoned".to_string())?;
    Ok(history.summaries())
}

#[tauri::command]
fn load_chat_session(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: String,
) -> Result<Vec<TranscriptEntry>, String> {
    let transcript = {
        let history = state
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        history
            .sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| session.messages.clone())
            .ok_or_else(|| "Диалог не найден.".to_string())?
    };
    {
        let mut snapshot = state
            .snapshot
            .lock()
            .map_err(|_| "snapshot lock poisoned".to_string())?;
        snapshot.transcript = transcript.clone();
        snapshot.pending_sources.clear();
        snapshot.pending_trace.clear();
        snapshot.pending_phases.clear();
        snapshot.pending_llm_timing = None;
    }
    *state
        .active_session
        .lock()
        .map_err(|_| "session lock poisoned".to_string())? = Some(id);
    let _ = app.emit(TRANSCRIPT_EVENT, transcript.clone());
    let _ = state.commands.send(EngineCommand::ResetConversation);
    Ok(transcript)
}

#[tauri::command]
fn new_chat(app: AppHandle, state: State<'_, DesktopState>) -> Result<(), String> {
    {
        let mut snapshot = state
            .snapshot
            .lock()
            .map_err(|_| "snapshot lock poisoned".to_string())?;
        snapshot.transcript.clear();
        snapshot.pending_sources.clear();
        snapshot.pending_trace.clear();
        snapshot.pending_phases.clear();
        snapshot.pending_llm_timing = None;
    }
    *state
        .active_session
        .lock()
        .map_err(|_| "session lock poisoned".to_string())? = None;
    let _ = app.emit(TRANSCRIPT_EVENT, Vec::<TranscriptEntry>::new());
    let _ = state.commands.send(EngineCommand::ResetConversation);
    Ok(())
}

#[tauri::command]
fn delete_chat_session(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: String,
) -> Result<Vec<ChatSessionSummary>, String> {
    let (summaries, was_active) = {
        let mut active = state
            .active_session
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        let mut history = state
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        history.sessions.retain(|session| session.id != id);
        let path = state.history_path.clone();
        let snapshot_history = history.clone();
        if let Err(err) = snapshot_history.save(&path) {
            eprintln!("chat history save: {err:#}");
        }
        let was_active = active.as_deref() == Some(id.as_str());
        if was_active {
            *active = None;
        }
        (history.summaries(), was_active)
    };
    if was_active {
        if let Ok(mut snapshot) = state.snapshot.lock() {
            snapshot.transcript.clear();
            snapshot.pending_sources.clear();
            snapshot.pending_trace.clear();
            snapshot.pending_phases.clear();
            snapshot.pending_llm_timing = None;
        }
        let _ = app.emit(TRANSCRIPT_EVENT, Vec::<TranscriptEntry>::new());
        let _ = state.commands.send(EngineCommand::ResetConversation);
    }
    Ok(summaries)
}

#[tauri::command]
fn export_chat(state: State<'_, DesktopState>, id: Option<String>) -> Result<String, String> {
    let (title, messages) = if let Some(id) = &id {
        let history = state
            .history
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?;
        let session = history
            .sessions
            .iter()
            .find(|session| &session.id == id)
            .ok_or_else(|| "Диалог не найден.".to_string())?;
        (session.title.clone(), session.messages.clone())
    } else {
        let snapshot = state
            .snapshot
            .lock()
            .map_err(|_| "snapshot lock poisoned".to_string())?;
        (
            "Диалог с JARVIS".to_string(),
            snapshot.transcript.clone(),
        )
    };
    if messages.is_empty() {
        return Err("В диалоге пока нет сообщений для экспорта.".to_string());
    }
    let mut markdown = format!("# {title}\n\n");
    for entry in &messages {
        let role = match entry.role.as_str() {
            "user" => "Вы",
            "assistant" => "JARVIS",
            _ => "Система",
        };
        markdown.push_str(&format!("## {role}\n\n{}\n\n", entry.text.trim()));
        if !entry.attachments.is_empty() {
            markdown.push_str(&format!(
                "_Вложения: {}_\n\n",
                entry.attachments.join(", ")
            ));
        }
        if !entry.sources.is_empty() {
            markdown.push_str("**Источники:**\n\n");
            for source in &entry.sources {
                markdown.push_str(&format!("- [{}]({})\n", source.title, source.url));
            }
            markdown.push('\n');
        }
    }
    let base = state
        .config()
        .db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("data"));
    let dir = base.join("exports");
    std::fs::create_dir_all(&dir).map_err(|err| format!("{err:#}"))?;
    let path = dir.join(format!("jarvis-chat-{}.md", now_ms()));
    std::fs::write(&path, markdown).map_err(|err| format!("{err:#}"))?;
    Ok(path.display().to_string())
}

fn hidden_command(program: &str) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

fn autostart_enabled() -> bool {
    hidden_command("reg.exe")
        .args(["query", AUTOSTART_KEY, "/v", AUTOSTART_VALUE])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn set_autostart_registry(enabled: bool) -> Result<()> {
    if enabled {
        let exe = std::env::current_exe().context("current executable path")?;
        let value = format!("\"{}\"", exe.display());
        let output = hidden_command("reg.exe")
            .args([
                "add",
                AUTOSTART_KEY,
                "/v",
                AUTOSTART_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ])
            .output()
            .context("reg add autostart")?;
        if !output.status.success() {
            anyhow::bail!(
                "не удалось включить автозапуск: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    } else {
        let output = hidden_command("reg.exe")
            .args(["delete", AUTOSTART_KEY, "/v", AUTOSTART_VALUE, "/f"])
            .output()
            .context("reg delete autostart")?;
        if !output.status.success() && autostart_enabled() {
            anyhow::bail!("не удалось отключить автозапуск");
        }
    }
    Ok(())
}

#[tauri::command]
async fn get_autostart() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(autostart_enabled)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_autostart(
    app: AppHandle,
    state: State<'_, DesktopState>,
    enabled: bool,
) -> Result<Settings, String> {
    tauri::async_runtime::spawn_blocking(move || set_autostart_registry(enabled))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("{err:#}"))?;
    let app_for_save = app.clone();
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_save.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        persist_settings(&state, |settings| {
            settings.system.start_with_windows = enabled;
        })
        .map(|(_, settings)| settings)
    })
    .await
    .map_err(|err| err.to_string())??;
    let _ = state
        .commands
        .send(EngineCommand::ApplySettings(Box::new(saved.clone())));
    let _ = app.emit(SETTINGS_CHANGED_EVENT, saved.clone());
    Ok(saved)
}

#[tauri::command]
async fn set_hotkey(
    app: AppHandle,
    state: State<'_, DesktopState>,
    hotkey: String,
) -> Result<Settings, String> {
    let hotkey = hotkey.trim().to_string();
    if hotkey.parse::<Shortcut>().is_err() {
        return Err("Некорректное сочетание клавиш.".to_string());
    }
    let previous = state.settings().system.hotkey.clone();
    let app_for_save = app.clone();
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_save.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        persist_settings(&state, |settings| {
            settings.system.hotkey = hotkey;
        })
        .map(|(_, settings)| settings)
    })
    .await
    .map_err(|err| err.to_string())??;
    if let Err(err) = refresh_global_shortcuts(&app, &saved) {
        let app_for_revert = app.clone();
        let previous_clone = previous.clone();
        let reverted = tauri::async_runtime::spawn_blocking(move || {
            let Some(state) = app_for_revert.try_state::<DesktopState>() else {
                return Err("JARVIS is still starting".to_string());
            };
            persist_settings(&state, |settings| {
                settings.system.hotkey = previous_clone;
            })
            .map(|(_, settings)| settings)
        })
        .await
        .map_err(|err| err.to_string())??;
        let _ = refresh_global_shortcuts(&app, &reverted);
        return Err(err);
    }
    if let Ok(mut snapshot) = state.snapshot.lock() {
        snapshot.hotkey = saved.system.hotkey.clone();
    }
    let _ = state
        .commands
        .send(EngineCommand::ApplySettings(Box::new(saved.clone())));
    let _ = app.emit(SETTINGS_CHANGED_EVENT, saved.clone());
    Ok(saved)
}

fn llm_provider_for_api_key_id(id: &str) -> Option<LlmProvider> {
    match id {
        "opencode" => Some(LlmProvider::Opencode),
        "openai" => Some(LlmProvider::Openai),
        "openrouter" => Some(LlmProvider::Openrouter),
        "groq" => Some(LlmProvider::Groq),
        "deepseek" => Some(LlmProvider::Deepseek),
        "gemini" => Some(LlmProvider::Gemini),
        "anthropic" => Some(LlmProvider::Anthropic),
        "custom_llm" => Some(LlmProvider::Custom),
        _ => None,
    }
}

fn env_api_key_set(id: &str) -> bool {
    if id == "opencode" {
        // LLM_API_KEY is provider-neutral. Report it for OpenCode only when the
        // `.env` configuration actually targets OpenCode.
        if std::env::var("OPENCODE_API_KEY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        let llm_key_set = std::env::var("LLM_API_KEY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        if !llm_key_set {
            return false;
        }
        let base = std::env::var("LLM_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("OPENCODE_BASE_URL")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or_else(|| LlmProvider::Opencode.default_base_url().to_string());
        let provider = jarvis_rs::config::resolve_llm_provider(
            std::env::var("LLM_PROVIDER").ok().as_deref(),
            &base,
        );
        return provider == LlmProvider::Opencode;
    }
    let names: &[&str] = match id {
        "openai" => &["OPENAI_API_KEY"],
        "openrouter" => &["OPENROUTER_API_KEY"],
        "groq" => &["GROQ_API_KEY"],
        "deepseek" => &["DEEPSEEK_API_KEY"],
        "gemini" => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        "anthropic" => &["ANTHROPIC_API_KEY"],
        "elevenlabs" => &["ELEVENLABS_API_KEY"],
        "custom_llm" => &["CUSTOM_LLM_API_KEY"],
        "custom_stt" => &["CUSTOM_STT_API_KEY"],
        "custom_tts" => &["CUSTOM_TTS_API_KEY"],
        "tavily" => &["TAVILY_API_KEY"],
        "brightdata" => &["BRIGHTDATA_API_KEY"],
        _ => &[],
    };
    names.iter().any(|name| {
        std::env::var(name)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    })
}

#[tauri::command]
async fn list_api_keys(state: State<'_, DesktopState>) -> Result<Vec<ApiKeyView>, String> {
    let config = state.config();
    let db_path = config.db_path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<ApiKeyView>, String> {
        Ok(API_KEY_DEFS
            .iter()
            .map(|(id, label, secret_name, description)| {
                let (stored, env_set) = match llm_provider_for_api_key_id(id) {
                    Some(provider) => {
                        let (_, source) = config.llm_provider_key_info(provider);
                        (source == "app", source == "env")
                    }
                    None => (
                        jarvis_rs::secrets::get(&db_path, secret_name).is_some(),
                        env_api_key_set(id),
                    ),
                };
                let source = if stored {
                    "app"
                } else if env_set {
                    "env"
                } else {
                    "none"
                };
                let (label, description) = if jarvis_rs::config::language_is_russian() {
                    let (ru_label, ru_description) = api_key_ru(id);
                    (ru_label.to_string(), ru_description.to_string())
                } else {
                    ((*label).to_string(), (*description).to_string())
                };
                ApiKeyView {
                    id: (*id).to_string(),
                    label,
                    configured: stored || env_set,
                    source: source.to_string(),
                    description,
                }
            })
            .collect())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn set_api_key(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: String,
    value: String,
) -> Result<(), String> {
    let secret_name = API_KEY_DEFS
        .iter()
        .find(|(key, _, _, _)| *key == id.as_str())
        .map(|(_, _, secret_name, _)| *secret_name)
        .ok_or_else(|| "unknown API key".to_string())?;
    let value = value.trim().to_string();
    if value.len() > 4096 {
        return Err("API key is too long".to_string());
    }
    let db_path = state.config().db_path;
    tauri::async_runtime::spawn_blocking(move || {
        let value = if value.is_empty() {
            None
        } else {
            Some(value.as_str())
        };
        jarvis_rs::secrets::set(&db_path, secret_name, value).map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())??;

    // Re-resolve the provider key in the running engine immediately. This
    // touches DPAPI, so keep it on the blocking pool and under the settings
    // write lock.
    let app_for_refresh = app.clone();
    let settings = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_refresh.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        reapply_config_from_settings(&state)
    })
    .await
    .map_err(|err| err.to_string())??;
    let _ = state
        .commands
        .send(EngineCommand::ApplySettings(Box::new(settings.clone())));
    let _ = app.emit(SETTINGS_CHANGED_EVENT, settings);
    Ok(())
}

#[tauri::command]
async fn get_spotify_cli_status() -> Result<jarvis_rs::spotify_cli::SpotifyCliStatus, String> {
    tauri::async_runtime::spawn_blocking(jarvis_rs::spotify_cli::status)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_spotify_client_id(
    client_id: String,
) -> Result<jarvis_rs::spotify_cli::SpotifyCliStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jarvis_rs::spotify_cli::save_client_id(&client_id).map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn login_spotify_cli() -> Result<jarvis_rs::spotify_cli::SpotifyCliStatus, String> {
    jarvis_rs::spotify_cli::login()
        .await
        .map_err(|err| format!("{err:#}"))?;
    tauri::async_runtime::spawn_blocking(jarvis_rs::spotify_cli::status)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
fn get_settings(state: State<'_, DesktopState>) -> Settings {
    state.settings()
}

#[tauri::command]
async fn save_settings(
    app: AppHandle,
    state: State<'_, DesktopState>,
    settings: Settings,
) -> Result<Settings, String> {
    let app_for_save = app.clone();
    let (old, settings) = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_save.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        persist_settings(&state, |current| *current = settings)
    })
    .await
    .map_err(|err| err.to_string())??;

    if old.barge_mode != settings.barge_mode {
        let _ = state
            .commands
            .send(EngineCommand::SetBargeMode(settings.barge_mode));
    }
    if old.tts.volume != settings.tts.volume {
        let volume = settings.tts.volume as f32 / 100.0;
        jarvis_rs::tts::set_volume(volume);
        let _ = state.commands.send(EngineCommand::SetTtsVolume(volume));
    }
    if old.system.hotkey != settings.system.hotkey
        || old.input.activation_mode != settings.input.activation_mode
        || old.input.push_to_talk_key != settings.input.push_to_talk_key
    {
        if let Err(err) = refresh_global_shortcuts(&app, &settings) {
            eprintln!("shortcuts: {err}");
        }
    }
    // Always push the latest settings into the running engine so service
    // toggles, personality, scenarios, speech rate and audio input changes
    // take effect without restarting the app.
    let _ = state
        .commands
        .send(EngineCommand::ApplySettings(Box::new(settings.clone())));

    // Preferred output device is persisted by `set_audio_output` after the
    // device switch succeeds; never apply it twice from a generic save.
    let _ = app.emit(SETTINGS_CHANGED_EVENT, settings.clone());
    Ok(settings)
}

#[tauri::command]
async fn list_models() -> Result<Vec<ModelStatus>, String> {
    tauri::async_runtime::spawn_blocking(models::statuses)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn list_provider_models(
    state: State<'_, DesktopState>,
    provider: Option<String>,
    base_url: Option<String>,
) -> Result<Vec<jarvis_rs::provider_models::ProviderModels>, String> {
    let config = state.config();
    let selected = provider.as_deref().and_then(LlmProvider::from_id_checked);
    let base_override = base_url
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    Ok(jarvis_rs::provider_models::list(config, selected, base_override).await)
}

fn emit_download(
    app: &AppHandle,
    id: &str,
    downloaded: u64,
    total: u64,
    done: bool,
    error: Option<String>,
) {
    let percent = downloaded
        .min(total)
        .checked_mul(100)
        .and_then(|value| value.checked_div(total))
        .unwrap_or(0) as u8;
    let _ = app.emit(
        DOWNLOAD_EVENT,
        DownloadProgress {
            id: id.to_string(),
            downloaded,
            total,
            percent,
            done,
            error,
        },
    );
}

async fn download_file(
    app: &AppHandle,
    id: &str,
    url: &str,
    dest: &std::path::Path,
    already: u64,
    estimate: u64,
    total: u64,
) -> Result<u64, String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("{err:#}"))?;
    }
    let part = dest.with_file_name(format!(
        "{}.part",
        dest.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("model")
    ));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60 * 60))
        .build()
        .map_err(|err| err.to_string())?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| format!("{err:#}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Сервер вернул {status}"));
    }
    let content_length = response.content_length();
    let expected = content_length.unwrap_or(estimate);
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|err| format!("{err:#}"))?;
    let mut downloaded = already;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| format!("{err:#}"))?;
        file.write_all(&chunk)
            .await
            .map_err(|err| format!("{err:#}"))?;
        downloaded += chunk.len() as u64;
        if last_emit.elapsed() >= Duration::from_millis(200) {
            last_emit = Instant::now();
            emit_download(app, id, downloaded, total.max(expected + already), false, None);
        }
    }
    file.flush().await.map_err(|err| format!("{err:#}"))?;
    drop(file);
    let size = tokio::fs::metadata(&part)
        .await
        .map_err(|err| format!("{err:#}"))?
        .len();
    match content_length {
        Some(expected) if size < expected => {
            return Err("Файл скачался не полностью. Попробуйте ещё раз.".to_string());
        }
        None if size == 0 => {
            return Err("Сервер вернул пустой файл. Попробуйте ещё раз.".to_string());
        }
        _ => {}
    }
    if dest.exists() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    tokio::fs::rename(&part, dest)
        .await
        .map_err(|err| format!("{err:#}"))?;
    emit_download(app, id, downloaded, total, false, None);
    Ok(downloaded)
}

fn prefetch_runtime_model(spec: &models::ModelSpec, dir: &std::path::Path) -> Result<()> {
    let Some(python) = models::runtime_python(spec.id) else {
        anyhow::bail!(
            "Не найдено окружение Python для {}. Создайте {} и установите зависимости.",
            spec.label,
            if spec.id == "supertonic" {
                "supertonic-venv"
            } else {
                "silero-venv"
            }
        );
    };
    let script = jarvis_rs::config::resolve_runtime_path(if spec.id == "supertonic" {
        "supertonic_worker.py"
    } else {
        "silero_worker.py"
    });
    if !script.exists() {
        anyhow::bail!("Не найден {}", script.display());
    }
    std::fs::create_dir_all(dir)?;
    let mut command = std::process::Command::new(&python);
    command
        .arg(&script)
        .arg(if spec.id == "supertonic" { "M3" } else { "baya" })
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .current_dir(jarvis_rs::config::app_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if spec.id == "supertonic" {
        command
            .env("HF_HOME", dir)
            .env("HF_HUB_CACHE", dir.join("hub"))
            .env("XDG_CACHE_HOME", dir);
    } else {
        command.env("TORCH_HOME", dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command
        .output()
        .with_context(|| format!("запуск {}", python.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "{}: {}",
            spec.label,
            stderr.lines().last().unwrap_or("не удалось скачать модель")
        );
    }
    if let Err(err) = models::mark_runtime_installed(spec.id) {
        eprintln!("models: {} marker: {err}", spec.id);
    }
    Ok(())
}

async fn apply_settings_to_engine(app: &AppHandle) -> Result<(), String> {
    let app_for_refresh = app.clone();
    let settings = tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app_for_refresh.try_state::<DesktopState>() else {
            return Err("JARVIS is still starting".to_string());
        };
        reapply_config_from_settings(&state)
    })
    .await
    .map_err(|err| err.to_string())??;
    if let Some(state) = app.try_state::<DesktopState>() {
        let _ = state
            .commands
            .send(EngineCommand::ApplySettings(Box::new(settings)));
    }
    Ok(())
}

#[tauri::command]
async fn download_model(app: AppHandle, id: String) -> Result<(), String> {
    let Some(state) = app.try_state::<DesktopState>() else {
        return Err("JARVIS is still starting".to_string());
    };
    let inserted = state
        .active_downloads
        .lock()
        .map_err(|_| "download lock poisoned".to_string())?
        .insert(id.clone());
    if !inserted {
        return Err("Эта модель уже скачивается. Дождитесь завершения.".to_string());
    }
    let result = download_model_inner(&app, &id).await;
    if let Some(state) = app.try_state::<DesktopState>()
        && let Ok(mut active) = state.active_downloads.lock()
    {
        active.remove(&id);
    }
    result
}

async fn download_model_inner(app: &AppHandle, id: &str) -> Result<(), String> {
    let Some(spec) = models::spec(id) else {
        return Err("Неизвестная модель".to_string());
    };
    let dir = models::spec_dir(spec);
    emit_download(app, id, 0, 1, false, None);
    if spec.runtime {
        let spec_copy = *spec;
        let dir_copy = dir.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            prefetch_runtime_model(&spec_copy, &dir_copy)
        })
        .await
        .map_err(|err| err.to_string())?;
        match result {
            Ok(()) => {
                emit_download(app, id, 1, 1, true, None);
                let _ = apply_settings_to_engine(app).await;
                return Ok(());
            }
            Err(err) => {
                let message = format!("{err:#}");
                emit_download(app, id, 0, 1, true, Some(message.clone()));
                return Err(message);
            }
        }
    }

    let total: u64 = spec.files.iter().map(|file| file.size).sum();
    let mut done = 0u64;
    for file in spec.files {
        let dest = dir.join(file.name);
        match download_file(app, id, file.url, &dest, done, file.size, total).await {
            Ok(now) => done = now,
            Err(err) => {
                emit_download(app, id, done, total, true, Some(err.clone()));
                return Err(err);
            }
        }
    }
    emit_download(app, id, total, total, true, None);
    let _ = apply_settings_to_engine(app).await;
    Ok(())
}

#[tauri::command]
async fn test_llm(
    state: State<'_, DesktopState>,
    provider: String,
    base_url: String,
    model: String,
) -> Result<String, String> {
    let provider = LlmProvider::from_id(&provider);
    let config = state.config();
    let key = config.llm_provider_api_key(provider);
    jarvis_rs::llm::test_connection(provider, &base_url, &model, &key)
        .await
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
fn show_main_window(app: AppHandle) {
    show_main(&app);
}

#[tauri::command]
fn window_minimize(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.minimize();
        let _ = app.emit(MAIN_VISIBILITY_EVENT, false);
    }
}

#[tauri::command]
fn window_toggle_maximize(app: AppHandle) -> bool {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_maximized().unwrap_or(false) {
            let _ = window.unmaximize();
        } else {
            let _ = window.maximize();
        }
        return window.is_maximized().unwrap_or(false);
    }
    false
}

#[tauri::command]
fn is_main_maximized(app: AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|window| window.is_maximized().ok())
        .unwrap_or(false)
}

#[tauri::command]
fn window_hide(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
        let _ = app.emit(MAIN_VISIBILITY_EVENT, false);
    }
}

fn main() {
    load_env();
    if let Err(err) = jarvis_rs::spotify_cli::sync_client_id_from_env() {
        eprintln!("spotify cli: {err:#}");
    }
    if let Err(err) = preflight_startup() {
        let message = format!("Не удалось запустить JARVIS:\n\n{err:#}");
        eprintln!("JARVIS: {message}");
        show_fatal_error("JARVIS — ошибка запуска", &message);
        std::process::exit(1);
    }
    let hotkey = std::env::var("JARVIS_HOTKEY")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_HOTKEY.to_string());

    let app_result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main(app);
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        handle_global_shortcut(app, shortcut);
                    }
                })
                .build(),
        )
        .setup(move |app| {
            let app_handle = app.handle().clone();
            if let Err(err) = start_engine(app_handle.clone(), hotkey.clone()) {
                eprintln!("JARVIS: Не удалось запустить JARVIS: {err:#}");
                std::process::exit(1);
            }
            setup_confirm_bridge(&app_handle);
            let initial_settings = app.state::<DesktopState>().settings();
            if !matches!(
                initial_settings.island_mode,
                jarvis_rs::config::IslandMode::Always
            ) && let Some(island) = app.get_webview_window("island")
            {
                let _ = island.hide();
            }
            setup_windows(app)?;
            setup_tray(app)?;
            if let Err(err) = refresh_global_shortcuts(&app_handle, &initial_settings) {
                eprintln!("JARVIS_HOTKEY: {err}");
            }
            if initial_settings.system.start_with_windows {
                let _ = tauri::async_runtime::spawn_blocking(|| {
                    if let Err(err) = set_autostart_registry(true) {
                        eprintln!("autostart: {err:#}");
                    }
                });
            }
            if initial_settings.system.start_minimized {
                if let Some(main) = app.get_webview_window("main") {
                    let _ = main.hide();
                    let _ = app.emit(MAIN_VISIBILITY_EVENT, false);
                }
            } else {
                show_main(&app_handle);
                let focus_app = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    show_main(&focus_app);
                });
            }

            if let Some(device) = initial_settings.preferred_output_device {
                let cfg = app.state::<DesktopState>().config();
                tauri::async_runtime::spawn(async move {
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        jarvis_rs::audio_output::set(&cfg, "system", &device)
                    })
                    .await;
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_state,
            send_ask,
            interrupt_turn,
            open_source,
            set_muted,
            set_barge_mode,
            get_output_volume,
            set_output_volume,
            get_tts_volume,
            set_tts_volume,
            set_island_visible,
            is_island_visible,
            list_reminders,
            delete_reminder,
            list_memories,
            delete_memory,
            clear_memories,
            get_pc_summary,
            rescan_pc_map,
            list_connected_services,
            set_service_enabled,
            add_mcp_service,
            remove_mcp_service,
            search_mcp_catalog,
            list_chat_sessions,
            load_chat_session,
            new_chat,
            delete_chat_session,
            export_chat,
            resolve_confirmation,
            get_autostart,
            set_autostart,
            set_hotkey,
            list_api_keys,
            set_api_key,
            get_spotify_cli_status,
            set_spotify_client_id,
            login_spotify_cli,
            get_settings,
            save_settings,
            list_models,
            list_provider_models,
            download_model,
            test_llm,
            list_audio_outputs,
            list_audio_inputs,
            set_audio_output,
            show_main_window,
            window_minimize,
            window_toggle_maximize,
            is_main_maximized,
            window_hide
        ])
        .run(tauri::generate_context!());
    if let Err(err) = app_result {
        eprintln!("Ошибка запуска JARVIS: {err:#}");
        std::process::exit(1);
    }
}
