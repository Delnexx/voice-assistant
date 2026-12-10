use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rodio::Player;
use rodio::source::{SineWave, Source};
use serde_json::Value;

use crate::config::Config;

enum Cmd {
    Say(String),
    Beep,
    Stop,
    Reset,
    Warmup,
    Wait(Sender<()>),
}

/// Work handed from the synthesis thread to the playback thread. Keeping them
/// separate means sentence N+1 is already being synthesized while sentence N
/// is still playing, which removes the audible gap between sentences.
enum Play {
    File(PathBuf),
    Beep,
    Marker(Sender<()>),
}

/// Lets the main thread stop playback from outside the worker.
#[derive(Clone)]
pub struct StopHandle {
    tx: Sender<Cmd>,
    current: Arc<Mutex<Option<Arc<Player>>>>,
    flag: Arc<AtomicBool>,
}

impl StopHandle {
    pub fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
        if let Ok(mut slot) = self.current.lock() {
            let _ = slot.take();
        }
    }
}

pub struct Tts {
    tx: Option<Sender<Cmd>>,
    synth_handle: Option<JoinHandle<()>>,
    play_handle: Option<JoinHandle<()>>,
    stop_handle: Option<StopHandle>,
}

impl Tts {
    pub fn spawn(cfg: Config) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        // Bounded queue gives the synthesizer a small lookahead without
        // piling up unbounded audio files after a barge-in.
        let (play_tx, play_rx) = mpsc::sync_channel::<Play>(8);
        let current: Arc<Mutex<Option<Arc<Player>>>> = Arc::new(Mutex::new(None));
        let flag = Arc::new(AtomicBool::new(false));

        let play_handle = {
            let current = current.clone();
            let flag = flag.clone();
            thread::spawn(move || playback_loop(play_rx, current, flag))
        };

        let synth_handle = {
            let flag = flag.clone();
            thread::spawn(move || synth_loop(cfg, rx, play_tx, flag))
        };

        Tts {
            tx: Some(tx.clone()),
            synth_handle: Some(synth_handle),
            play_handle: Some(play_handle),
            stop_handle: Some(StopHandle { tx, current, flag }),
        }
    }

    pub fn handle(&self) -> StopHandle {
        self.stop_handle
            .as_ref()
            .expect("tts already finished")
            .clone()
    }

    pub fn say(&self, text: &str) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Say(text.to_string()));
        }
    }

    pub fn beep(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Beep);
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

fn synth_loop(cfg: Config, rx: Receiver<Cmd>, play_tx: SyncSender<Play>, flag: Arc<AtomicBool>) {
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
            Cmd::Warmup => {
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
                        Ok(path) => {
                            let _ = std::fs::remove_file(path);
                        }
                        Err(err) => eprintln!("tts warmup: {err}"),
                    }
                    index += 1;
                }
            }
            Cmd::Beep => {
                if !flag.load(Ordering::SeqCst) && play_tx.send(Play::Beep).is_err() {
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
            Cmd::Say(text) => {
                if flag.load(Ordering::SeqCst) || text.trim().is_empty() {
                    continue;
                }
                match synthesize(&cfg, &engine, &mut silero, &mut supertonic, &text, index) {
                    Ok(path) => {
                        if flag.load(Ordering::SeqCst) {
                            let _ = std::fs::remove_file(&path);
                        } else if let Err(err) = play_tx.send(Play::File(path)) {
                            // Drop the file if playback has already stopped.
                            if let Play::File(path) = err.0 {
                                let _ = std::fs::remove_file(path);
                            }
                        }
                    }
                    Err(err) => eprintln!("tts error: {err}"),
                }
                index += 1;
            }
        }
    }
}

fn playback_loop(
    rx: Receiver<Play>,
    current: Arc<Mutex<Option<Arc<Player>>>>,
    flag: Arc<AtomicBool>,
) {
    let mut sink = match rodio::DeviceSinkBuilder::open_default_sink() {
        Ok(sink) => sink,
        Err(err) => {
            eprintln!("audio output error: {err}");
            // Keep acknowledging Wait markers so wait_idle cannot hang.
            for item in rx {
                if let Play::Marker(ack) = item {
                    let _ = ack.send(());
                }
            }
            return;
        }
    };
    sink.log_on_drop(false);

    for item in rx {
        match item {
            Play::File(path) => {
                if flag.load(Ordering::SeqCst) {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if let Ok(file) = File::open(&path) {
                    if let Ok(player) = rodio::play(sink.mixer(), BufReader::new(file)) {
                        let player = Arc::new(player);
                        if let Ok(mut slot) = current.lock() {
                            *slot = Some(player.clone());
                        }
                        while !player.empty() {
                            if flag.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(20));
                        }
                        drop(player);
                        if let Ok(mut slot) = current.lock() {
                            slot.take();
                        }
                    }
                }
                let _ = std::fs::remove_file(&path);
            }
            Play::Beep => {
                // Wake acknowledgement: a short tone is faster than
                // synthesizing speech and cannot be mistaken for a spoken
                // command.
                if flag.load(Ordering::SeqCst) {
                    continue;
                }
                let player = Player::connect_new(sink.mixer());
                player.append(
                    SineWave::new(880.0)
                        .take_duration(Duration::from_millis(110))
                        .amplify(0.12),
                );
                player.sleep_until_end();
            }
            Play::Marker(ack) => {
                let _ = ack.send(());
            }
        }
    }
}

fn ensure_silero(cfg: &Config, slot: &mut Option<SileroWorker>, engine: &mut String) {
    if slot.is_some() {
        return;
    }
    match SileroWorker::start(cfg) {
        Ok(worker) => *slot = Some(worker),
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
            eprintln!("tts: supertonic {} ready", cfg.supertonic_voice);
        }
        Err(err) => {
            eprintln!("supertonic недоступен ({err}), переключаюсь на Silero");
            *engine = "silero".to_string();
        }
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

fn synthesize(
    cfg: &Config,
    engine: &str,
    silero: &mut Option<SileroWorker>,
    supertonic: &mut Option<SupertonicWorker>,
    text: &str,
    index: usize,
) -> Result<PathBuf> {
    let path = cfg
        .temp_dir
        .join(format!("tts_{}_{index}.wav", std::process::id()));
    let mut active = engine.to_string();

    if active == "supertonic" {
        ensure_supertonic(cfg, supertonic, &mut active);
        let failed = if let Some(worker) = supertonic.as_mut() {
            match worker.synth(cfg, text, &path) {
                Ok(()) => return Ok(path),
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
        return Ok(path);
    }

    if active == "silero" {
        ensure_silero(cfg, silero, &mut active);
        if let Some(worker) = silero.as_mut() {
            match worker.synth(text, &path) {
                Ok(()) => return Ok(path),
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
    Ok(path)
}

fn synthesize_piper(
    cfg: &Config,
    voice: &Path,
    text: &str,
    path: &Path,
    length_scale: &str,
    sentence_silence: &str,
) -> Result<()> {
    let mut child = Command::new(&cfg.piper_bin)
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
        .stderr(Stdio::null())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("piper exited with {status}");
    }
    Ok(())
}

struct SileroWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl SileroWorker {
    fn start(cfg: &Config) -> Result<Self> {
        let mut child = Command::new(&cfg.silero_python)
            .arg(&cfg.silero_script)
            .arg(&cfg.silero_speaker)
            .arg("48000")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to start {}", cfg.silero_python.display()))?;

        let stdin = child.stdin.take().context("silero stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("silero stdout")?);
        let mut worker = SileroWorker {
            child,
            stdin,
            stdout,
        };

        let mut line = String::new();
        worker.stdout.read_line(&mut line)?;
        let value: Value = serde_json::from_str(line.trim()).context("silero handshake")?;
        if !value["ready"].as_bool().unwrap_or(false) {
            bail!("silero worker did not start");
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
        self.stdout.read_line(&mut line)?;
        let value: Value = serde_json::from_str(line.trim()).context("silero reply")?;
        if value["ok"].as_bool().unwrap_or(false) {
            Ok(())
        } else {
            bail!("silero: {}", value["error"].as_str().unwrap_or("unknown"))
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
}

impl SupertonicWorker {
    fn start(cfg: &Config) -> Result<Self> {
        let mut command = Command::new(&cfg.supertonic_python);
        command
            .arg(&cfg.supertonic_script)
            .arg(&cfg.supertonic_voice)
            .arg(&cfg.supertonic_lang)
            .arg(&cfg.supertonic_speed)
            .arg(&cfg.supertonic_steps)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(parent) = cfg.supertonic_script.parent() {
            command.current_dir(parent);
        }
        let mut child = command.spawn().with_context(|| {
            format!(
                "failed to start {} (создай venv: python -m venv supertonic-venv)",
                cfg.supertonic_python.display()
            )
        })?;

        let stdin = child.stdin.take().context("supertonic stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("supertonic stdout")?);
        let mut worker = SupertonicWorker {
            child,
            stdin,
            stdout,
        };

        let mut line = String::new();
        worker.stdout.read_line(&mut line)?;
        let value: Value = serde_json::from_str(line.trim()).context("supertonic handshake")?;
        if !value["ready"].as_bool().unwrap_or(false) {
            bail!("supertonic worker did not start");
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
        self.stdout.read_line(&mut line)?;
        let value: Value = serde_json::from_str(line.trim()).context("supertonic reply")?;
        if value["ok"].as_bool().unwrap_or(false) {
            Ok(())
        } else {
            bail!(
                "supertonic: {}",
                value["error"].as_str().unwrap_or("unknown")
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
    use super::SupertonicWorker;
    use crate::config::Config;
    use std::path::PathBuf;

    /// Manual smoke test: `cargo test --release supertonic_worker_smoke -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn supertonic_worker_smoke() {
        let env_file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".env");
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
        let env_file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".env");
        let _ = dotenvy::from_path(env_file);
        let cfg = Config::from_env().unwrap();
        let mut silero = None;
        let mut supertonic = None;
        let path = super::synthesize(
            &cfg,
            "supertonic",
            &mut silero,
            &mut supertonic,
            "По сути, всё работает. Только порт поменяй.",
            999,
        )
        .unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 10_000);
        let _ = std::fs::remove_file(path);
    }
}
