#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use jarvis_rs::{AssistantState, BargeMode, Config, EngineCommand, EngineEvent, JarvisEngine};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio::sync::{broadcast, mpsc};

const DEFAULT_HOTKEY: &str = "Ctrl+Shift+Space";
const EVENT_NAME: &str = "jarvis://event";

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

struct DesktopState {
    commands: mpsc::UnboundedSender<EngineCommand>,
    snapshot: Mutex<Snapshot>,
    config: Config,
    tray_mic: Mutex<Option<MenuItem<tauri::Wry>>>,
    tray_mode: Mutex<Option<MenuItem<tauri::Wry>>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn push_transcript(snapshot: &mut Snapshot, role: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    snapshot.transcript.push(TranscriptEntry {
        role: role.to_string(),
        text: text.to_string(),
        at: now_ms(),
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
        EngineEvent::Transcript { text, .. } => push_transcript(snapshot, "user", text),
        EngineEvent::AssistantReply { text, .. } => push_transcript(snapshot, "assistant", text),
        EngineEvent::BargeModeChanged(mode) => snapshot.barge_mode = *mode,
        EngineEvent::TtsVolumeChanged(_) => {}
        EngineEvent::Error(err) => push_transcript(snapshot, "system", err),
        _ => {}
    }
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
    }
}

fn toggle_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

fn setup_windows(app: &mut tauri::App) -> tauri::Result<()> {
    if let Some(main) = app.get_webview_window("main") {
        let main_for_close = main.clone();
        main.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = main_for_close.hide();
            }
        });
    }

    if let Some(island) = app.get_webview_window("island")
        && let Ok(Some(monitor)) = island.primary_monitor()
    {
        let scale = monitor.scale_factor();
        let width = (240.0 * scale) as i32;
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
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &mic, &mode, &quit])?;

    {
        let state = app.state::<DesktopState>();
        if let Ok(mut slot) = state.tray_mic.lock() {
            *slot = Some(mic.clone());
        }
        if let Ok(mut slot) = state.tray_mode.lock() {
            *slot = Some(mode.clone());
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
async fn get_initial_state(state: State<'_, DesktopState>) -> Result<Snapshot, String> {
    let cfg = state.config.clone();
    let audio_outputs = tauri::async_runtime::spawn_blocking(move || outputs(&cfg))
        .await
        .ok()
        .and_then(|result| result.ok())
        .unwrap_or_default();
    let mut snapshot = state
        .snapshot
        .lock()
        .map_err(|_| "snapshot lock poisoned".to_string())?
        .clone();
    snapshot.audio_outputs = audio_outputs;
    Ok(snapshot)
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
    let window = app
        .get_webview_window("island")
        .ok_or_else(|| "island window not found".to_string())?;
    if visible {
        window.show().map_err(|err| err.to_string())
    } else {
        window.hide().map_err(|err| err.to_string())
    }
}

#[tauri::command]
fn is_island_visible(app: AppHandle) -> bool {
    app.get_webview_window("island")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(false)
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

#[tauri::command]
fn show_main_window(app: AppHandle) {
    show_main(&app);
}

#[tauri::command]
fn window_minimize(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.minimize();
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
            set_muted,
            set_barge_mode,
            get_output_volume,
            set_output_volume,
            get_tts_volume,
            set_tts_volume,
            set_island_visible,
            is_island_visible,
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
