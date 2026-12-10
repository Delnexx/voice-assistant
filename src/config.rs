use std::path::PathBuf;

use anyhow::{Context, Result};

#[derive(Clone)]
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub stt_engine: String,
    pub stt_fallback_qwen: bool,
    pub gigaam_bin: PathBuf,
    pub gigaam_model: PathBuf,
    pub gigaam_threads: i32,
    pub gigaam_language: String,
    pub qwen_asr_dir: PathBuf,
    pub qwen_asr_provider: String,
    pub qwen_asr_threads: i32,
    pub qwen_asr_max_new_tokens: i32,
    pub qwen_asr_language: Option<String>,
    pub qwen_asr_debug: bool,
    pub wake_enabled: bool,
    pub continuous_chat: bool,
    pub barge_in: bool,
    pub wake_words: Vec<String>,
    pub wake_beep: bool,
    pub wake_debug: bool,
    pub wake_silence_ms: u64,
    pub wake_timeout_secs: u64,
    pub wake_min_rms: f32,
    pub piper_bin: PathBuf,
    pub piper_voice: PathBuf,
    pub piper_voice_en: PathBuf,
    pub apps_file: PathBuf,
    pub temp_dir: PathBuf,
    pub tool_root: PathBuf,
    pub soundvolumeview_bin: PathBuf,
    pub audio_headphones: Option<String>,
    pub audio_speakers: Option<String>,
    pub input_device: Option<String>,
    pub brightdata_api_key: Option<String>,
    pub brightdata_zone: String,
    pub piper_length: String,
    pub piper_silence: String,
    pub tts_engine: String,
    pub silero_python: PathBuf,
    pub silero_script: PathBuf,
    pub silero_speaker: String,
    pub supertonic_python: PathBuf,
    pub supertonic_script: PathBuf,
    pub supertonic_voice: String,
    pub supertonic_lang: String,
    pub supertonic_speed: String,
    pub supertonic_steps: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let api_key = std::env::var("OPENCODE_API_KEY")
            .context("OPENCODE_API_KEY is not set (put it in .env)")?;
        let base_url = std::env::var("OPENCODE_BASE_URL")
            .unwrap_or_else(|_| "https://opencode.ai/inference/go".to_string());
        let model = std::env::var("JARVIS_MODEL").unwrap_or_else(|_| "glm-5.3-flash".to_string());
        let wake_words = parse_wake_words(
            &std::env::var("WAKE_WORDS").unwrap_or_else(|_| "джарвис,jarvis".to_string()),
        );
        let wake_words = if wake_words.is_empty() {
            parse_wake_words("джарвис,jarvis")
        } else {
            wake_words
        };

        let temp_dir = std::env::temp_dir().join("jarvis-rs");
        std::fs::create_dir_all(&temp_dir)?;

        Ok(Config {
            api_key,
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            stt_engine: std::env::var("STT_ENGINE")
                .unwrap_or_else(|_| "gigaam".to_string())
                .trim()
                .to_lowercase(),
            stt_fallback_qwen: env_bool("STT_FALLBACK_QWEN", true),
            gigaam_bin: env_path("GIGAAM_BIN", "tools/audio-cpp/audiocpp_cli.exe"),
            gigaam_model: env_path(
                "GIGAAM_MODEL",
                "models/gigaam-v4-audiocpp/gigaam-v4-rnnt-q8_0.gguf",
            ),
            gigaam_threads: env_i32("GIGAAM_THREADS", 8),
            gigaam_language: std::env::var("GIGAAM_LANGUAGE")
                .unwrap_or_else(|_| "auto".to_string())
                .trim()
                .to_lowercase(),
            qwen_asr_dir: env_path("QWEN_ASR_DIR", "models/qwen3-asr-1.7b-int8"),
            qwen_asr_provider: std::env::var("QWEN_ASR_PROVIDER")
                .unwrap_or_else(|_| "cpu".to_string())
                .trim()
                .to_lowercase(),
            qwen_asr_threads: env_i32("QWEN_ASR_THREADS", 8),
            qwen_asr_max_new_tokens: env_i32("QWEN_ASR_MAX_NEW_TOKENS", 256),
            qwen_asr_language: std::env::var("QWEN_ASR_LANGUAGE")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            qwen_asr_debug: env_bool("QWEN_ASR_DEBUG", false),
            wake_enabled: env_bool("WAKE_ENABLED", true),
            continuous_chat: env_bool("CONTINUOUS_CHAT", true),
            barge_in: env_bool("BARGE_IN", true),
            wake_words,
            wake_beep: env_bool("WAKE_BEEP", false),
            wake_debug: env_bool("WAKE_DEBUG", false),
            wake_silence_ms: env_u64("WAKE_SILENCE_MS", 700).clamp(200, 2_000),
            wake_timeout_secs: env_u64("WAKE_TIMEOUT_SECS", 8).clamp(2, 60),
            wake_min_rms: env_f32("WAKE_MIN_RMS", 0.01).clamp(0.0005, 0.05),
            piper_bin: env_path("PIPER_BIN", "tools/piper/piper/piper.exe"),
            piper_voice: env_path("PIPER_VOICE", "models/ru_RU-irina-medium.onnx"),
            piper_voice_en: env_path("PIPER_VOICE_EN", "models/en_US-lessac-medium.onnx"),
            apps_file: env_path("JARVIS_APPS", "apps.json"),
            tool_root: std::env::var("JARVIS_TOOL_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(|_| {
                    std::env::var("USERPROFILE")
                        .map(PathBuf::from)
                        .unwrap_or_else(|_| PathBuf::from("."))
                }),
            soundvolumeview_bin: env_path(
                "SOUNDVOLUMEVIEW_BIN",
                "tools/soundvolumeview/SoundVolumeView.exe",
            ),
            audio_headphones: std::env::var("AUDIO_DEVICE_HEADPHONES")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            audio_speakers: std::env::var("AUDIO_DEVICE_SPEAKERS")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            input_device: std::env::var("JARVIS_INPUT_DEVICE")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            brightdata_api_key: std::env::var("BRIGHTDATA_API_KEY")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            brightdata_zone: std::env::var("BRIGHTDATA_ZONE")
                .unwrap_or_else(|_| "serp_api1".to_string()),
            piper_length: std::env::var("PIPER_LENGTH_SCALE")
                .unwrap_or_else(|_| "0.85".to_string()),
            piper_silence: std::env::var("PIPER_SENTENCE_SILENCE")
                .unwrap_or_else(|_| "0.05".to_string()),
            tts_engine: std::env::var("TTS_ENGINE")
                .unwrap_or_else(|_| "silero".to_string())
                .trim()
                .to_lowercase(),
            silero_python: env_path("SILERO_PYTHON", "silero-venv/Scripts/python.exe"),
            silero_script: env_path("SILERO_SCRIPT", "silero_worker.py"),
            silero_speaker: std::env::var("SILERO_SPEAKER").unwrap_or_else(|_| "baya".to_string()),
            supertonic_python: env_path("SUPERTONIC_PYTHON", "supertonic-venv/Scripts/python.exe"),
            supertonic_script: env_path("SUPERTONIC_SCRIPT", "supertonic_worker.py"),
            supertonic_voice: std::env::var("SUPERTONIC_VOICE")
                .unwrap_or_else(|_| "M1".to_string())
                .trim()
                .to_uppercase(),
            supertonic_lang: std::env::var("SUPERTONIC_LANG")
                .unwrap_or_else(|_| "ru".to_string())
                .trim()
                .to_lowercase(),
            supertonic_speed: std::env::var("SUPERTONIC_SPEED")
                .unwrap_or_else(|_| "1.0".to_string()),
            supertonic_steps: std::env::var("SUPERTONIC_STEPS").unwrap_or_else(|_| "8".to_string()),
            temp_dir,
        })
    }

    pub fn chat_url(&self) -> String {
        format!("{}/openai/v1/chat/completions", self.base_url)
    }
}

fn env_path(key: &str, default: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var(key).unwrap_or_else(|_| default.to_string()));
    if path.is_absolute() {
        path
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)
    }
}

fn env_bool(key: &str, default: bool) -> bool {
    std::env::var(key)
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_lowercase().as_str(),
                "1" | "true" | "yes" | "on" | "да"
            )
        })
        .unwrap_or(default)
}

fn env_f32(key: &str, default: f32) -> f32 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

fn env_i32(key: &str, default: i32) -> i32 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

/// `WAKE_WORDS` accepts comma/semicolon separated phrases. Latin and Cyrillic
/// spellings of the same word can both be listed; matching transliterates them.
fn parse_wake_words(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}
