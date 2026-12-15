//! Optional STT/TTS diagnostic logs.
//!
//! Timings for STT and TTS are intentionally kept out of the chat transcript;
//! they are written to `data/logs/stt.log` and `data/logs/tts.log` only while
//! the corresponding switch is enabled in Settings or via environment.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::{Config, log_timestamp};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

static STT_ENABLED: AtomicBool = AtomicBool::new(false);
static TTS_ENABLED: AtomicBool = AtomicBool::new(false);

/// Update the live log switches after configuration/settings changes.
pub fn configure(stt: bool, tts: bool) {
    STT_ENABLED.store(stt, Ordering::Relaxed);
    TTS_ENABLED.store(tts, Ordering::Relaxed);
}

pub fn stt_enabled() -> bool {
    STT_ENABLED.load(Ordering::Relaxed)
}

pub fn tts_enabled() -> bool {
    TTS_ENABLED.load(Ordering::Relaxed)
}

pub fn stt_log_path(cfg: &Config) -> PathBuf {
    log_path_for(&cfg.db_path, "stt.log")
}

pub fn tts_log_path(cfg: &Config) -> PathBuf {
    log_path_for(&cfg.db_path, "tts.log")
}

fn log_path_for(db_path: &Path, file_name: &str) -> PathBuf {
    let dir = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("logs");
    dir.join(file_name)
}

/// Append one STT diagnostic line when STT logging is enabled.
pub fn write_stt(cfg: &Config, message: &str) {
    if stt_enabled() {
        append_to(&stt_log_path(cfg), "stt", message);
    }
}

/// Append one TTS diagnostic line when TTS logging is enabled.
pub fn write_tts(cfg: &Config, message: &str) {
    if tts_enabled() {
        append_to(&tts_log_path(cfg), "tts", message);
    }
}

/// Append a line to a specific log path (used by background TTS threads that
/// carry the resolved path instead of a full `Config` clone).
pub fn append_tts_at(path: &Path, message: &str) {
    if tts_enabled() {
        append_to(path, "tts", message);
    }
}

fn append_to(path: &Path, subsystem: &str, message: &str) {
    static WRITE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(metadata) = fs::metadata(path)
        && metadata.len() > MAX_LOG_BYTES
    {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("jarvis.log");
        let backup = path.with_file_name(format!("{file_name}.1"));
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(path, &backup);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let clean = message.replace(['\r', '\n'], " ");
        let _ = writeln!(file, "[{}] [{}] {}", log_timestamp(), subsystem, clean);
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_LOG_BYTES, append_to, log_path_for};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        std::env::temp_dir().join(format!(
            "jarvis-logs-{label}-{}-{stamp}",
            std::process::id()
        ))
    }

    #[test]
    fn log_paths_live_next_to_the_database() {
        let db = std::path::Path::new("work").join("data").join("jarvis.db");
        assert_eq!(
            log_path_for(&db, "stt.log"),
            std::path::Path::new("work")
                .join("data")
                .join("logs")
                .join("stt.log")
        );
        assert_eq!(
            log_path_for(std::path::Path::new("jarvis.db"), "tts.log"),
            std::path::Path::new(".").join("logs").join("tts.log")
        );
    }

    #[test]
    fn appends_and_rotates_log_lines() {
        let dir = temp_dir("append");
        let path = dir.join("stt.log");
        append_to(&path, "stt", "first line");
        append_to(&path, "stt", "second\nline");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[stt] first line"));
        assert!(text.contains("[stt] second line"));

        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_LOG_BYTES + 1).unwrap();
        drop(file);
        append_to(&path, "stt", "after rotation");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("after rotation"));
        assert!(dir.join("stt.log.1").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
