#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use jarvis_rs::pc_control::PcSummary;
use jarvis_rs::tools::SourceLink;
use jarvis_rs::{AssistantState, BargeMode, Config, EngineCommand, EngineEvent, JarvisEngine};
use serde::Serialize;
use serde_json::Value;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio::sync::{broadcast, mpsc};

const DEFAULT_HOTKEY: &str = "Ctrl+Shift+Space";
const EVENT_NAME: &str = "jarvis://event";
const MAIN_VISIBILITY_EVENT: &str = "jarvis://main-visibility";

#[derive(Clone, Copy, Default, Serialize)]
struct AudioLevel {
    input: f32,
    output: f32,
}

#[derive(Clone, Serialize)]
struct TranscriptEntry {
    role: String,
    text: String,
    at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<SourceLink>,
}

#[derive(Clone, Serialize)]
struct Snapshot {
    state: AssistantState,
    muted: bool,
    barge_mode: BargeMode,
    hotkey: String,
    transcript: Vec<TranscriptEntry>,
    audio_outputs: Vec<AudioOutputView>,
    audio_level: AudioLevel,
    #[serde(skip)]
    pending_sources: Vec<SourceLink>,
}

impl Snapshot {
    fn new(hotkey: String, barge_mode: BargeMode) -> Self {
        Self {
            state: AssistantState::Idle,
            muted: false,
            barge_mode,
            hotkey,
            transcript: Vec::new(),
            audio_outputs: Vec::new(),
            audio_level: AudioLevel::default(),
            pending_sources: Vec::new(),
        }
    }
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
}

#[derive(Clone, Serialize)]
struct ApiKeyView {
    id: String,
    label: String,
    configured: bool,
    source: String,
}

const API_KEY_DEFS: [(&str, &str, &str); 2] = [
    (
        "tavily",
        "Tavily",
        jarvis_rs::secrets::TAVILY_API_KEY,
    ),
    (
        "brightdata",
        "Bright Data",
        jarvis_rs::secrets::BRIGHTDATA_API_KEY,
    ),
];

struct DesktopState {
    commands: mpsc::UnboundedSender<EngineCommand>,
    snapshot: Mutex<Snapshot>,
    config: Config,
    tray_mic: Mutex<Option<MenuItem<tauri::Wry>>>,
    tray_mode: Mutex<Option<MenuItem<tauri::Wry>>>,
    tray_island: Mutex<Option<MenuItem<tauri::Wry>>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn push_transcript(snapshot: &mut Snapshot, role: &str, text: &str, sources: Vec<SourceLink>) {
    if text.trim().is_empty() {
        return;
    }
    snapshot.transcript.push(TranscriptEntry {
        role: role.to_string(),
        text: text.to_string(),
        at: now_ms(),
        sources,
    });
    if snapshot.transcript.len() > 80 {
        snapshot.transcript.remove(0);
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
        EngineEvent::Transcript { text, .. } => {
            snapshot.pending_sources.clear();
            push_transcript(snapshot, "user", text, Vec::new());
        }
        EngineEvent::AssistantReply { text, .. } => {
            let sources = std::mem::take(&mut snapshot.pending_sources);
            push_transcript(snapshot, "assistant", text, sources);
        }
        EngineEvent::ToolFinished {
            name, sources, ..
        } if name == "web_search" => {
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
        EngineEvent::ToolFinished { .. } => {}
        EngineEvent::BargeModeChanged(mode) => snapshot.barge_mode = *mode,
        EngineEvent::TtsVolumeChanged(_) => {}
        // Technical diagnostics stay out of the human-facing transcript; the
        // UI maps live errors to friendly notices instead.
        EngineEvent::Error(_) => snapshot.pending_sources.clear(),
        _ => {}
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
            "Скрыть островок"
        } else {
            "Показать островок"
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
            "Включить микрофон"
        } else {
            "Пауза микрофона"
        });
    }
    if let Ok(item) = state.tray_mode.lock()
        && let Some(item) = item.as_ref()
    {
        let _ = item.set_text(match mode {
            BargeMode::Classic => "Режим: Обычный",
            BargeMode::Live => "Режим: Живой диалог",
        });
    }
    update_island_tray_label(app, island_visible(app));
}

fn load_env() {
    let env_file = jarvis_rs::config::resolve_runtime_path(".env");
    if env_file.exists() {
        let _ = dotenvy::from_path_override(&env_file);
    }
}

fn start_engine(app: AppHandle, hotkey: String) -> Result<()> {
    let config = Config::from_env()?;
    let handle = tauri::async_runtime::block_on(async { JarvisEngine::start(config.clone()) })?;
    let commands = handle.command_sender();
    let mut events = handle.subscribe();
    drop(handle);

    let initial_mode = config.voice_barge_mode;
    let state = DesktopState {
        commands,
        snapshot: Mutex::new(Snapshot::new(hotkey, initial_mode)),
        config,
        tray_mic: Mutex::new(None),
        tray_mode: Mutex::new(None),
        tray_island: Mutex::new(None),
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

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = app.emit(MAIN_VISIBILITY_EVENT, true);
    }
}

fn toggle_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
            let _ = app.emit(MAIN_VISIBILITY_EVENT, false);
        } else {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            let _ = app.emit(MAIN_VISIBILITY_EVENT, true);
        }
    }
}

fn setup_windows(app: &mut tauri::App) -> tauri::Result<()> {
    if let Some(main) = app.get_webview_window("main") {
        let main_for_close = main.clone();
        let app_for_close = app.handle().clone();
        main.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = main_for_close.hide();
                let _ = app_for_close.emit(MAIN_VISIBILITY_EVENT, false);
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
    let open = MenuItem::with_id(app, "open", "Открыть JARVIS", true, None::<&str>)?;
    let mic = MenuItem::with_id(app, "mic", "Пауза микрофона", true, None::<&str>)?;
    let mode = MenuItem::with_id(app, "mode", "Режим: Обычный", true, None::<&str>)?;
    let island = MenuItem::with_id(
        app,
        "island",
        if island_visible(app.handle()) {
            "Скрыть островок"
        } else {
            "Показать островок"
        },
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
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
                    "Включить микрофон"
                } else {
                    "Пауза микрофона"
                });
            }
            "mode" => {
                let state = app.state::<DesktopState>();
                let mode = {
                    let Ok(mut snapshot) = state.snapshot.lock() else {
                        return;
                    };
                    snapshot.barge_mode = match snapshot.barge_mode {
                        BargeMode::Classic => BargeMode::Live,
                        BargeMode::Live => BargeMode::Classic,
                    };
                    let _ = state
                        .commands
                        .send(EngineCommand::SetBargeMode(snapshot.barge_mode));
                    snapshot.barge_mode
                };
                let _ = mode_event.set_text(match mode {
                    BargeMode::Classic => "Режим: Обычный",
                    BargeMode::Live => "Режим: Живой диалог",
                });
            }
            "island" => {
                let _ = apply_island_visibility(app, !island_visible(app));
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

fn register_hotkey(app: &AppHandle, hotkey: &str) {
    let Ok(shortcut) = hotkey.parse::<Shortcut>() else {
        eprintln!("JARVIS_HOTKEY: invalid shortcut {hotkey:?}; global hotkey disabled");
        return;
    };
    if let Err(err) = app.global_shortcut().register(shortcut) {
        eprintln!("JARVIS_HOTKEY: could not register {hotkey:?}: {err}");
    }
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
    let cfg = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || outputs(&cfg))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn set_audio_output(
    state: State<'_, DesktopState>,
    device: String,
    target: Option<String>,
) -> Result<String, String> {
    let cfg = state.config.clone();
    let target = target.unwrap_or_else(|| "system".to_string());
    tauri::async_runtime::spawn_blocking(move || {
        jarvis_rs::audio_output::set(&cfg, &target, &device)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
fn send_ask(state: State<'_, DesktopState>, text: String) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("empty text".to_string());
    }
    state
        .commands
        .send(EngineCommand::SubmitText { text, speak: true })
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
    let cfg = state.config.clone();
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
    let cfg = state.config.clone();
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
fn set_tts_volume(state: State<'_, DesktopState>, value: u8) -> Result<(), String> {
    let volume = tts_unit(value);
    jarvis_rs::tts::set_volume(volume);
    state
        .commands
        .send(EngineCommand::SetTtsVolume(volume))
        .map_err(|_| "engine is not running".to_string())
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
fn set_barge_mode(state: State<'_, DesktopState>, mode: BargeMode) -> Result<(), String> {
    if let Ok(mut snapshot) = state.snapshot.lock() {
        snapshot.barge_mode = mode;
    }
    state
        .commands
        .send(EngineCommand::SetBargeMode(mode))
        .map_err(|_| "engine is not running".to_string())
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

fn mcp_services(root: &Value) -> BTreeMap<String, bool> {
    let mut services = BTreeMap::new();
    for section in ["servers", "mcpServers"] {
        let Some(servers) = root.get(section).and_then(Value::as_object) else {
            continue;
        };
        for (name, server) in servers {
            let enabled = !server
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            services
                .entry(name.clone())
                .and_modify(|current| *current = *current && enabled)
                .or_insert(enabled);
        }
    }
    services
}

#[tauri::command]
async fn list_connected_services() -> Result<Vec<ConnectedServiceView>, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<Vec<ConnectedServiceView>, String> {
        let path = mcp_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(&path).map_err(|err| format!("{err:#}"))?;
        let root: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|_| "Не удалось прочитать список сервисов.".to_string())?;
        Ok(mcp_services(&root)
            .into_iter()
            .map(|(name, enabled)| ConnectedServiceView { name, enabled })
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
        let raw = std::fs::read_to_string(&path).map_err(|err| format!("{err:#}"))?;
        let mut root: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|_| "Не удалось прочитать настройки сервисов.".to_string())?;
        let Some(root) = root.as_object_mut() else {
            return Err("Не удалось прочитать настройки сервисов.".to_string());
        };
        let mut changed = false;
        for section in ["servers", "mcpServers"] {
            let Some(servers) = root.get_mut(section).and_then(Value::as_object_mut) else {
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
        let serialized =
            serde_json::to_string_pretty(&root).map_err(|err| format!("{err:#}"))? + "\n";
        std::fs::write(&path, serialized).map_err(|err| format!("{err:#}"))?;
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn list_api_keys(state: State<'_, DesktopState>) -> Result<Vec<ApiKeyView>, String> {
    let db_path = state.config.db_path.clone();
    let tavily_env = state.config.tavily_api_key.is_some();
    let brightdata_env = state.config.brightdata_api_key.is_some();
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<ApiKeyView>, String> {
        Ok(API_KEY_DEFS
            .iter()
            .map(|(id, label, env_name)| {
                let stored = jarvis_rs::secrets::get(&db_path, env_name).is_some();
                let env_set = match *id {
                    "tavily" => tavily_env,
                    _ => brightdata_env,
                };
                let source = if stored {
                    "app"
                } else if env_set {
                    "env"
                } else {
                    "none"
                };
                ApiKeyView {
                    id: (*id).to_string(),
                    label: (*label).to_string(),
                    configured: stored || env_set,
                    source: source.to_string(),
                }
            })
            .collect())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn set_api_key(
    state: State<'_, DesktopState>,
    id: String,
    value: String,
) -> Result<(), String> {
    let env_name = API_KEY_DEFS
        .iter()
        .find(|(key, _, _)| *key == id.as_str())
        .map(|(_, _, env_name)| *env_name)
        .ok_or_else(|| "unknown API key".to_string())?;
    let value = value.trim().to_string();
    if value.len() > 4096 {
        return Err("API key is too long".to_string());
    }
    let db_path = state.config.db_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let value = if value.is_empty() {
            None
        } else {
            Some(value.as_str())
        };
        jarvis_rs::secrets::set(&db_path, env_name, value).map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())?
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
fn window_toggle_maximize(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_maximized().unwrap_or(false) {
            let _ = window.unmaximize();
        } else {
            let _ = window.maximize();
        }
    }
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
    let hotkey = std::env::var("JARVIS_HOTKEY")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_HOTKEY.to_string());

    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        handle_hotkey(app);
                    }
                })
                .build(),
        )
        .setup(move |app| {
            let app_handle = app.handle().clone();
            start_engine(app_handle.clone(), hotkey.clone())?;
            setup_windows(app)?;
            setup_tray(app)?;
            register_hotkey(&app_handle, &hotkey);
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
            get_pc_summary,
            rescan_pc_map,
            list_connected_services,
            set_service_enabled,
            list_api_keys,
            set_api_key,
            list_audio_outputs,
            set_audio_output,
            show_main_window,
            window_minimize,
            window_toggle_maximize,
            window_hide
        ])
        .run(tauri::generate_context!())
        .expect("error while running JARVIS desktop");
}
