//! Windows audio ducking (WASAPI) and media control (SMTC).

use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::Interface;

use crate::config::clamp_duck_level;

/// COM apartment initialized on a helper thread. `RPC_E_CHANGED_MODE` means the
/// thread was already initialized in another mode; in that case we must not
/// call `CoUninitialize` ourselves.
struct ComApartment {
    owner: bool,
}

impl ComApartment {
    fn init_mta() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            return Ok(Self { owner: true });
        }
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Self { owner: false });
        }
        bail!(
            "CoInitializeEx(COINIT_MULTITHREADED) failed: 0x{:08x}",
            hr.0 as u32
        )
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.owner {
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn should_duck_session(pid: u32, active: bool, self_pid: u32) -> bool {
    active && pid != 0 && pid != self_pid
}

pub(crate) fn duck_volume(original: f32, level: f32) -> f32 {
    (original * clamp_duck_level(level)).clamp(0.0, 1.0)
}

/// Lowers every active audio session except JARVIS's own and system sounds,
/// then restores the exact original per-session volume when dropped.
pub struct AudioDuckGuard {
    stop: Option<Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl AudioDuckGuard {
    pub fn acquire(level: f32) -> Option<Self> {
        let level = clamp_duck_level(level);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);

        let worker = thread::Builder::new()
            .name("jarvis-audio-duck".to_string())
            .spawn(move || duck_worker(level, ready_tx, stop_rx))
            .ok()?;

        match ready_rx.recv_timeout(Duration::from_millis(800)) {
            Ok(true) => Some(Self {
                stop: Some(stop_tx),
                worker: Some(worker),
            }),
            _ => {
                drop(stop_tx);
                let _ = worker.join();
                None
            }
        }
    }
}

impl Drop for AudioDuckGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct DuckedSession {
    volume: ISimpleAudioVolume,
    original: f32,
}

fn duck_worker(level: f32, ready: SyncSender<bool>, stop: Receiver<()>) {
    let _apartment = match ComApartment::init_mta() {
        Ok(apartment) => apartment,
        Err(err) => {
            eprintln!("audio duck: {err}");
            let _ = ready.send(false);
            return;
        }
    };

    let sessions = match collect_ducked_sessions(level) {
        Ok(sessions) => sessions,
        Err(err) => {
            eprintln!("audio duck: {err}");
            let _ = ready.send(false);
            return;
        }
    };
    if sessions.is_empty() {
        let _ = ready.send(false);
        return;
    }
    if ready.send(true).is_err() {
        // The main thread gave up waiting; undo the duck immediately.
        restore_sessions(&sessions);
        return;
    }

    let _ = stop.recv();
    restore_sessions(&sessions);
}

fn collect_ducked_sessions(level: f32) -> Result<Vec<DuckedSession>> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|err| anyhow!("MMDeviceEnumerator: {err}"))?;
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }
        .map_err(|err| anyhow!("default render device: {err}"))?;
    let manager: IAudioSessionManager2 = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|err| anyhow!("session manager: {err}"))?;
    let sessions = unsafe { manager.GetSessionEnumerator() }
        .map_err(|err| anyhow!("session enumerator: {err}"))?;
    let count = unsafe { sessions.GetCount() }.map_err(|err| anyhow!("session count: {err}"))?;

    let self_pid = std::process::id();
    let mut selected: Vec<DuckedSession> = Vec::new();
    for index in 0..count {
        let control = unsafe { sessions.GetSession(index) }
            .map_err(|err| anyhow!("session {index}: {err}"))?;
        let control2: IAudioSessionControl2 = control
            .cast()
            .map_err(|err| anyhow!("session control: {err}"))?;
        let pid = unsafe { control2.GetProcessId() }.unwrap_or(0);
        let active = unsafe { control2.GetState() }
            .map(|state| state == AudioSessionStateActive)
            .unwrap_or(false);
        if !should_duck_session(pid, active, self_pid) {
            continue;
        }
        let volume: ISimpleAudioVolume = control.cast()?;
        let original =
            unsafe { volume.GetMasterVolume() }.map_err(|err| anyhow!("session volume: {err}"))?;
        selected.push(DuckedSession { volume, original });
    }

    for session in &selected {
        let target = duck_volume(session.original, level);
        if let Err(err) = unsafe { session.volume.SetMasterVolume(target, std::ptr::null()) } {
            restore_sessions(&selected);
            return Err(anyhow!("duck volume: {err}"));
        }
    }
    Ok(selected)
}

fn restore_sessions(sessions: &[DuckedSession]) {
    for session in sessions {
        let _ = unsafe {
            session
                .volume
                .SetMasterVolume(session.original, std::ptr::null())
        };
    }
}

#[derive(Debug, Clone, Default)]
pub struct NowPlaying {
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub status: String,
}

impl NowPlaying {
    pub fn is_spotify(&self) -> bool {
        is_spotify_app(&self.app_id)
    }
}

/// Confirm that an SMTC action reached the requested state. This deliberately
/// checks the reported playback status/track instead of trusting the async
/// command's boolean acknowledgement.
pub fn action_confirms(action: &str, before: &NowPlaying, after: &NowPlaying) -> bool {
    match action {
        "pause" => matches!(after.status.as_str(), "paused" | "stopped"),
        "play" => after.status == "playing",
        "toggle" => {
            after.status != before.status
                && matches!(after.status.as_str(), "playing" | "paused" | "stopped")
        }
        "next" | "previous" => {
            after.title != before.title
                || after.artist != before.artist
                || after.album != before.album
        }
        _ => false,
    }
}

/// Poll SMTC for a short bounded window (~250 ms plus one final poll) until the
/// requested transition is visible. Callers must not report success when this
/// returns `None`.
pub async fn confirm_action(
    action: &str,
    before: &NowPlaying,
    prefer_spotify: bool,
) -> Option<NowPlaying> {
    // Spotify's SMTC status typically propagates in ~250-300 ms. Keep the
    // bounded wait close to the requested 250 ms but allow one final poll.
    const CONFIRM_TIMEOUT: Duration = Duration::from_millis(300);
    const POLL_INTERVAL: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + CONFIRM_TIMEOUT;
    loop {
        if let Ok(Some(after)) = now_playing(prefer_spotify).await
            && action_confirms(action, before, &after)
        {
            return Some(after);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        tokio::time::sleep(remaining.min(POLL_INTERVAL)).await;
    }
}

fn is_spotify_app(app_id: &str) -> bool {
    app_id.to_ascii_lowercase().contains("spotify")
}

pub(crate) fn select_session(
    app_ids: &[String],
    playing: &[bool],
    current: Option<usize>,
    prefer_spotify: bool,
) -> Option<usize> {
    if app_ids.is_empty() {
        return None;
    }
    if prefer_spotify {
        if let Some(index) = app_ids.iter().enumerate().position(|(index, app)| {
            playing.get(index).copied().unwrap_or(false) && is_spotify_app(app)
        }) {
            return Some(index);
        }
        if let Some(index) = app_ids.iter().position(|app| is_spotify_app(app)) {
            return Some(index);
        }
    }
    if let Some(index) = current.filter(|index| *index < app_ids.len()) {
        return Some(index);
    }
    if let Some(index) = playing.iter().position(|playing| *playing) {
        return Some(index);
    }
    Some(0)
}

enum SmtcRequest {
    NowPlaying {
        prefer_spotify: bool,
        reply: tokio::sync::oneshot::Sender<Result<Option<NowPlaying>>>,
    },
    Control {
        action: String,
        prefer_spotify: bool,
        reply: tokio::sync::oneshot::Sender<Result<bool>>,
    },
}

impl SmtcRequest {
    fn fail(self, message: &str) {
        match self {
            SmtcRequest::NowPlaying { reply, .. } => {
                let _ = reply.send(Err(anyhow!("{message}")));
            }
            SmtcRequest::Control { reply, .. } => {
                let _ = reply.send(Err(anyhow!("{message}")));
            }
        }
    }
}

static SMTC_WORKER: OnceLock<Option<Sender<SmtcRequest>>> = OnceLock::new();

fn smtc_sender() -> Result<&'static Sender<SmtcRequest>> {
    SMTC_WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            match thread::Builder::new()
                .name("jarvis-smtc".to_string())
                .spawn(move || smtc_worker(rx))
            {
                Ok(_) => Some(tx),
                Err(err) => {
                    eprintln!("SMTC worker: failed to spawn: {err}");
                    None
                }
            }
        })
        .as_ref()
        .ok_or_else(|| anyhow!("SMTC worker unavailable"))
}

/// Dedicated MTA thread with one current-thread Tokio runtime for the whole
/// process. COM/SMTC calls are serialized through this channel instead of
/// spawning a blocking task and rebuilding an apartment/runtime per request.
fn smtc_worker(rx: Receiver<SmtcRequest>) {
    let _apartment = match ComApartment::init_mta() {
        Ok(apartment) => apartment,
        Err(err) => {
            let message = format!("SMTC COM init: {err:#}");
            eprintln!("{message}");
            for request in rx {
                request.fail(&message);
            }
            return;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let message = format!("SMTC runtime: {err}");
            eprintln!("{message}");
            for request in rx {
                request.fail(&message);
            }
            return;
        }
    };

    while let Ok(request) = rx.recv() {
        match request {
            SmtcRequest::NowPlaying {
                prefer_spotify,
                reply,
            } => {
                let _ = reply.send(runtime.block_on(now_playing_inner(prefer_spotify)));
            }
            SmtcRequest::Control {
                action,
                prefer_spotify,
                reply,
            } => {
                let _ = reply.send(runtime.block_on(control_inner(&action, prefer_spotify)));
            }
        }
    }
}

pub async fn now_playing(prefer_spotify: bool) -> Result<Option<NowPlaying>> {
    let (reply, reply_rx) = tokio::sync::oneshot::channel();
    smtc_sender()?
        .send(SmtcRequest::NowPlaying {
            prefer_spotify,
            reply,
        })
        .map_err(|_| anyhow!("SMTC worker stopped"))?;
    reply_rx
        .await
        .map_err(|_| anyhow!("SMTC worker dropped request"))?
}

async fn now_playing_inner(prefer_spotify: bool) -> Result<Option<NowPlaying>> {
    let Some(session) = selected_session(prefer_spotify).await? else {
        return Ok(None);
    };
    let app_id = session
        .SourceAppUserModelId()
        .map(|value| value.to_string_lossy())
        .unwrap_or_default();
    let status = session
        .GetPlaybackInfo()
        .ok()
        .and_then(|info| info.PlaybackStatus().ok())
        .map(status_label)
        .unwrap_or("unknown")
        .to_string();
    let (title, artist, album) = match session.TryGetMediaPropertiesAsync() {
        Ok(operation) => match operation.await {
            Ok(properties) => (
                properties
                    .Title()
                    .map(|value| value.to_string_lossy())
                    .unwrap_or_default(),
                properties
                    .Artist()
                    .map(|value| value.to_string_lossy())
                    .unwrap_or_default(),
                properties
                    .AlbumTitle()
                    .map(|value| value.to_string_lossy())
                    .unwrap_or_default(),
            ),
            Err(_) => (String::new(), String::new(), String::new()),
        },
        Err(_) => (String::new(), String::new(), String::new()),
    };
    Ok(Some(NowPlaying {
        app_id,
        title,
        artist,
        album,
        status,
    }))
}

pub async fn control(action: &str, prefer_spotify: bool) -> Result<bool> {
    let (reply, reply_rx) = tokio::sync::oneshot::channel();
    smtc_sender()?
        .send(SmtcRequest::Control {
            action: action.to_string(),
            prefer_spotify,
            reply,
        })
        .map_err(|_| anyhow!("SMTC worker stopped"))?;
    reply_rx
        .await
        .map_err(|_| anyhow!("SMTC worker dropped request"))?
}

async fn control_inner(action: &str, prefer_spotify: bool) -> Result<bool> {
    let Some(session) = selected_session(prefer_spotify).await? else {
        return Ok(false);
    };
    let accepted = match action {
        "play" => session.TryPlayAsync()?.await?,
        "pause" => session.TryPauseAsync()?.await?,
        "toggle" => session.TryTogglePlayPauseAsync()?.await?,
        "next" => session.TrySkipNextAsync()?.await?,
        "previous" => session.TrySkipPreviousAsync()?.await?,
        other => bail!("unknown SMTC action: {other}"),
    };
    Ok(accepted)
}

async fn selected_session(
    prefer_spotify: bool,
) -> Result<Option<GlobalSystemMediaTransportControlsSession>> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .map_err(|err| anyhow!("SMTC manager: {err}"))?
        .await
        .map_err(|err| anyhow!("SMTC manager: {err}"))?;
    let sessions = manager
        .GetSessions()
        .map_err(|err| anyhow!("SMTC sessions: {err}"))?;
    let count = sessions
        .Size()
        .map_err(|err| anyhow!("SMTC session count: {err}"))?;

    let mut entries = Vec::new();
    let mut app_ids = Vec::new();
    let mut playing = Vec::new();
    for index in 0..count {
        let session = sessions
            .GetAt(index)
            .map_err(|err| anyhow!("SMTC session {index}: {err}"))?;
        let app_id = session
            .SourceAppUserModelId()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default();
        let is_playing = session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok())
            .is_some_and(|status| {
                status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
            });
        app_ids.push(app_id);
        playing.push(is_playing);
        entries.push(session);
    }

    let current = manager.GetCurrentSession().ok().and_then(|session| {
        let app_id = session.SourceAppUserModelId().ok()?.to_string_lossy();
        app_ids.iter().position(|candidate| candidate == &app_id)
    });
    Ok(select_session(&app_ids, &playing, current, prefer_spotify)
        .and_then(|index| entries.into_iter().nth(index)))
}

fn status_label(status: GlobalSystemMediaTransportControlsSessionPlaybackStatus) -> &'static str {
    match status.0 {
        0 => "closed",
        2 => "changing",
        3 => "stopped",
        4 => "playing",
        5 => "paused",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        NowPlaying, action_confirms, duck_volume, is_spotify_app, select_session,
        should_duck_session,
    };

    fn media(status: &str, title: &str) -> NowPlaying {
        NowPlaying {
            app_id: "Spotify.exe".to_string(),
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            status: status.to_string(),
        }
    }

    #[test]
    fn confirms_pause_only_after_status_leaves_playing() {
        let playing = media("playing", "Song");
        let paused = media("paused", "Song");
        let still_playing = media("playing", "Song");
        assert!(action_confirms("pause", &playing, &paused));
        assert!(action_confirms(
            "pause",
            &playing,
            &media("stopped", "Song")
        ));
        assert!(!action_confirms("pause", &playing, &still_playing));
        assert!(action_confirms("play", &paused, &playing));
        assert!(!action_confirms("play", &playing, &paused));
    }

    #[test]
    fn confirms_track_skip_only_after_metadata_changes() {
        let before = media("playing", "Song A");
        let after = NowPlaying {
            title: "Song B".to_string(),
            ..before.clone()
        };
        assert!(action_confirms("next", &before, &after));
        assert!(!action_confirms("next", &before, &before));
        assert!(action_confirms(
            "toggle",
            &before,
            &media("paused", "Song A")
        ));
        assert!(!action_confirms("toggle", &before, &before));
    }

    #[test]
    fn filters_system_sounds_and_self() {
        let self_pid = 4242;
        assert!(should_duck_session(100, true, self_pid));
        assert!(!should_duck_session(0, true, self_pid));
        assert!(!should_duck_session(self_pid, true, self_pid));
        assert!(!should_duck_session(100, false, self_pid));
    }

    #[test]
    fn scales_session_volume() {
        assert!((duck_volume(0.8, 0.25) - 0.2).abs() < 1e-6);
        assert_eq!(duck_volume(1.0, 1.5), 1.0);
        assert_eq!(duck_volume(1.0, -0.5), 0.0);
    }

    #[test]
    fn prefers_spotify_only_when_requested() {
        let apps = vec![
            "MSEdge".to_string(),
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify".to_string(),
        ];
        assert!(is_spotify_app(&apps[1]));
        assert_eq!(
            select_session(&apps, &[true, false], Some(0), true),
            Some(1)
        );
        assert_eq!(
            select_session(&apps, &[true, false], Some(0), false),
            Some(0)
        );
        assert_eq!(select_session(&apps, &[false, true], None, false), Some(1));
        assert_eq!(select_session(&[], &[], None, true), None);
    }

    /// Manual check against the real audio stack; skipped in CI.
    #[test]
    #[ignore = "manual: exercises WASAPI ducking against live audio sessions"]
    fn manual_duck_guard_smoke() {
        let guard = super::AudioDuckGuard::acquire(0.25);
        std::thread::sleep(std::time::Duration::from_millis(250));
        drop(guard);
    }
}
