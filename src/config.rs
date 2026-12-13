use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::Result;

/// Process-wide config, published by `main`. The Android DJ bridge is built
/// from a tool call site that has no `&Config`, so it reads this instead of
/// touching `std::env` itself.
static ACTIVE: OnceLock<Config> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BargeMode {
    Classic,
    Live,
}

impl BargeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            BargeMode::Classic => "classic",
            BargeMode::Live => "live",
        }
    }

    /// `VOICE_BARGE_MODE` wins. When it is absent, an explicitly configured
    /// `REALTIME_BARGE_IN=true` keeps older `.env` files on live mode.
    pub fn from_env(voice_mode: Option<&str>, realtime: Option<&str>) -> Self {
        if let Some(raw) = voice_mode.map(str::trim).filter(|raw| !raw.is_empty()) {
            return match raw.to_lowercase().as_str() {
                "live" => BargeMode::Live,
                "classic" => BargeMode::Classic,
                _ => BargeMode::Classic,
            };
        }
        match realtime.map(str::trim).filter(|raw| !raw.is_empty()) {
            Some(raw) if raw.eq_ignore_ascii_case("true") || raw == "1" => BargeMode::Live,
            _ => BargeMode::Classic,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub vision_url: String,
    pub vision_api_key: String,
    pub vision_model: String,
    pub max_tokens: u32,
    pub temperature: f64,
    pub reasoning_effort: Option<String>,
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
    pub barge_in_min_rms: f32,
    pub aec_enabled: bool,
    pub voice_barge_mode: BargeMode,
    pub barge_warmup_ms: u64,
    pub realtime_barge_in: bool,
    pub barge_speech_trigger_ms: u64,
    pub wake_words: Vec<String>,
    pub wake_beep: bool,
    pub debug: bool,
    pub wake_debug: bool,
    pub wake_silence_ms: u64,
    pub wake_timeout_secs: u64,
    pub wake_min_rms: f32,
    pub wake_max_segment_secs: u64,
    pub wake_vad_mode: String,
    pub piper_bin: PathBuf,
    pub piper_voice: PathBuf,
    pub piper_voice_en: PathBuf,
    pub apps_file: PathBuf,
    pub db_path: PathBuf,
    pub temp_dir: PathBuf,
    pub tool_root: PathBuf,
    pub soundvolumeview_bin: PathBuf,
    pub audio_headphones: Option<String>,
    pub audio_speakers: Option<String>,
    pub input_device: Option<String>,
    pub adb_bin: String,
    pub adb_serial: Option<String>,
    pub tavily_api_key: Option<String>,
    pub brightdata_api_key: Option<String>,
    pub brightdata_zone: String,
    pub piper_length: String,
    pub piper_silence: String,
    pub tts_engine: String,
    pub tts_max_sentences: usize,
    pub tts_max_chars: usize,
    pub tts_volume: f32,
    pub audio_duck_enabled: bool,
    pub audio_duck_level: f32,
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
        // LLM_API_KEY is the provider-neutral name. Older .env files keep
        // working through OPENCODE_API_KEY. An explicitly present but empty
        // LLM_API_KEY means "no auth" (Ollama/LM Studio), so presence wins
        // over the legacy fallback.
        let llm_key = std::env::var("LLM_API_KEY").ok();
        let opencode_key = std::env::var("OPENCODE_API_KEY").ok();
        let api_key = pick_api_key(llm_key.as_deref(), opencode_key.as_deref());
        let llm_url = std::env::var("LLM_URL").ok();
        let opencode_url = std::env::var("OPENCODE_BASE_URL").ok();
        let base_url = pick_string(
            llm_url.as_deref(),
            opencode_url.as_deref(),
            "https://opencode.ai/inference/go",
        );
        let model =
            std::env::var("JARVIS_MODEL").unwrap_or_else(|_| "deepseek-v4.1-flash".to_string());
        let vision_url_env = std::env::var("VISION_URL").ok();
        let vision_key_env = std::env::var("VISION_API_KEY").ok();
        let vision_model_env = std::env::var("VISION_MODEL").ok();
        let vision_url = pick_string(vision_url_env.as_deref(), llm_url.as_deref(), &base_url);
        let vision_api_key = pick_string(vision_key_env.as_deref(), Some(api_key.as_str()), "");
        let vision_model = pick_string(vision_model_env.as_deref(), Some(model.as_str()), "");
        let wake_words = parse_wake_words(
            &std::env::var("WAKE_WORDS").unwrap_or_else(|_| "джарвис,jarvis".to_string()),
        );
        let wake_words = if wake_words.is_empty() {
            parse_wake_words("джарвис,jarvis")
        } else {
            wake_words
        };

        let jarvis_debug_env = std::env::var("JARVIS_DEBUG").ok();
        let wake_debug_env = std::env::var("WAKE_DEBUG").ok();
        let (debug, wake_debug) =
            parse_debug_flags(jarvis_debug_env.as_deref(), wake_debug_env.as_deref());

        let voice_barge_mode = BargeMode::from_env(
            std::env::var("VOICE_BARGE_MODE").ok().as_deref(),
            std::env::var("REALTIME_BARGE_IN").ok().as_deref(),
        );

        let temp_dir = std::env::temp_dir().join("jarvis-rs");
        std::fs::create_dir_all(&temp_dir)?;

        Ok(Config {
            api_key,
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            vision_url: vision_url.trim_end_matches('/').to_string(),
            vision_api_key,
            vision_model,
            max_tokens: env_u64("JARVIS_MAX_TOKENS", 800).clamp(1, 32_768) as u32,
            temperature: env_f64("LLM_TEMPERATURE", 0.2).clamp(0.0, 1.5),
            reasoning_effort: match std::env::var("LLM_REASONING_EFFORT") {
                Ok(value) if value.trim().is_empty() => None,
                Ok(value) => Some(value.trim().to_string()),
                Err(_) => Some("none".to_string()),
            },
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
            qwen_asr_language: match std::env::var("QWEN_ASR_LANGUAGE") {
                Ok(value) if value.trim().is_empty() => None,
                Ok(value) => Some(value.trim().to_string()),
                Err(_) => Some("Russian".to_string()),
            },
            qwen_asr_debug: env_bool("QWEN_ASR_DEBUG", false),
            wake_enabled: env_bool("WAKE_ENABLED", true),
            continuous_chat: env_bool("CONTINUOUS_CHAT", true),
            barge_in: env_bool("BARGE_IN", true),
            barge_in_min_rms: barge_in_min_rms_from(
                std::env::var("BARGE_IN_MIN_RMS").ok().as_deref(),
            ),
            aec_enabled: env_bool("AEC_ENABLED", true),
            voice_barge_mode,
            barge_warmup_ms: barge_warmup_ms_from(std::env::var("BARGE_WARMUP_MS").ok().as_deref()),
            realtime_barge_in: voice_barge_mode == BargeMode::Live,
            barge_speech_trigger_ms: barge_speech_trigger_ms_from(
                std::env::var("BARGE_SPEECH_TRIGGER_MS").ok().as_deref(),
            ),
            wake_words,
            wake_beep: env_bool("WAKE_BEEP", false),
            debug,
            wake_debug,
            wake_silence_ms: wake_silence_ms_from(std::env::var("WAKE_SILENCE_MS").ok().as_deref()),
            wake_timeout_secs: env_u64("WAKE_TIMEOUT_SECS", 8).clamp(2, 60),
            wake_min_rms: env_f32("WAKE_MIN_RMS", 0.01).clamp(0.0005, 0.05),
            wake_max_segment_secs: wake_max_segment_secs_from(
                std::env::var("WAKE_MAX_SEGMENT_SECS").ok().as_deref(),
            ),
            wake_vad_mode: wake_vad_mode_from(std::env::var("WAKE_VAD_MODE").ok().as_deref()),
            piper_bin: env_path("PIPER_BIN", "tools/piper/piper/piper.exe"),
            piper_voice: env_path("PIPER_VOICE", "models/ru_RU-irina-medium.onnx"),
            piper_voice_en: env_path("PIPER_VOICE_EN", "models/en_US-lessac-medium.onnx"),
            apps_file: env_path("JARVIS_APPS", "apps.json"),
            db_path: env_path("JARVIS_DB_PATH", "data/jarvis.db"),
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
            adb_bin: std::env::var("ADB_BIN")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "adb".to_string()),
            adb_serial: std::env::var("ADB_SERIAL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            tavily_api_key: std::env::var("TAVILY_API_KEY")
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
                .unwrap_or_else(|_| "supertonic".to_string())
                .trim()
                .to_lowercase(),
            tts_max_sentences: env_u64("TTS_MAX_SENTENCES", 2).clamp(1, 32) as usize,
            tts_max_chars: env_u64("TTS_MAX_CHARS", 300).clamp(50, 5_000) as usize,
            tts_volume: tts_volume_from(std::env::var("TTS_VOLUME").ok().as_deref()),
            audio_duck_enabled: env_bool("AUDIO_DUCK_ENABLED", true),
            audio_duck_level: duck_level_from(std::env::var("AUDIO_DUCK_LEVEL").ok().as_deref()),
            silero_python: env_path("SILERO_PYTHON", "silero-venv/Scripts/python.exe"),
            silero_script: env_path("SILERO_SCRIPT", "silero_worker.py"),
            silero_speaker: std::env::var("SILERO_SPEAKER").unwrap_or_else(|_| "baya".to_string()),
            supertonic_python: env_path("SUPERTONIC_PYTHON", "supertonic-venv/Scripts/python.exe"),
            supertonic_script: env_path("SUPERTONIC_SCRIPT", "supertonic_worker.py"),
            supertonic_voice: std::env::var("SUPERTONIC_VOICE")
                .unwrap_or_else(|_| "M3".to_string())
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
        build_chat_url(&self.base_url)
    }

    pub fn vision_chat_url(&self) -> String {
        build_chat_url(&self.vision_url)
    }

    /// Publish the active config so components built without a `&Config`
    /// handle (the Android DJ bridge) can read the same settings.
    pub fn publish(&self) {
        let _ = ACTIVE.set(self.clone());
    }

    pub fn active() -> Option<&'static Self> {
        ACTIVE.get()
    }

    /// Lines printed by `--config`. Secrets are always masked as
    /// `<set>`/`<unset>`; raw keys and tokens never reach stdout.
    pub fn config_report(&self) -> Vec<String> {
        let stored_tavily = crate::secrets::get(&self.db_path, crate::secrets::TAVILY_API_KEY);
        let stored_brightdata =
            crate::secrets::get(&self.db_path, crate::secrets::BRIGHTDATA_API_KEY);
        let tavily = self.tavily_api_key.as_deref().or(stored_tavily.as_deref());
        let brightdata = self
            .brightdata_api_key
            .as_deref()
            .or(stored_brightdata.as_deref());
        vec![
            format!("JARVIS_MODEL={}", self.model),
            format!("LLM_URL={}", self.base_url),
            format!("JARVIS_MAX_TOKENS={}", self.max_tokens),
            format!("JARVIS_DB_PATH={}", self.db_path.display()),
            format!(
                "JARVIS_INPUT_DEVICE={}",
                option_or_unset(self.input_device.as_deref())
            ),
            format!("JARVIS_TOOL_ROOT={}", self.tool_root.display()),
            format!("JARVIS_APPS={}", self.apps_file.display()),
            format!("SOUNDVOLUMEVIEW_BIN={}", self.soundvolumeview_bin.display()),
            format!(
                "AUDIO_DEVICE_HEADPHONES={}",
                option_or_unset(self.audio_headphones.as_deref())
            ),
            format!(
                "AUDIO_DEVICE_SPEAKERS={}",
                option_or_unset(self.audio_speakers.as_deref())
            ),
            format!("VISION_URL={}", self.vision_url),
            format!("VISION_MODEL={}", self.vision_model),
            format!("LLM_TEMPERATURE={}", self.temperature),
            format!(
                "LLM_REASONING_EFFORT={}",
                self.reasoning_effort.as_deref().unwrap_or("<omitted>")
            ),
            format!("STT_ENGINE={}", self.stt_engine),
            format!("STT_FALLBACK_QWEN={}", self.stt_fallback_qwen),
            format!("GIGAAM_BIN={}", self.gigaam_bin.display()),
            format!("GIGAAM_MODEL={}", self.gigaam_model.display()),
            format!("GIGAAM_THREADS={}", self.gigaam_threads),
            format!("GIGAAM_LANGUAGE={}", self.gigaam_language),
            format!("QWEN_ASR_DIR={}", self.qwen_asr_dir.display()),
            format!("QWEN_ASR_PROVIDER={}", self.qwen_asr_provider),
            format!("QWEN_ASR_THREADS={}", self.qwen_asr_threads),
            format!("QWEN_ASR_MAX_NEW_TOKENS={}", self.qwen_asr_max_new_tokens),
            format!("QWEN_ASR_DEBUG={}", self.qwen_asr_debug),
            format!(
                "QWEN_ASR_LANGUAGE={}",
                self.qwen_asr_language.as_deref().unwrap_or("auto")
            ),
            format!("PIPER_LENGTH_SCALE={}", self.piper_length),
            format!("TTS_ENGINE={}", self.tts_engine),
            format!("TTS_MAX_SENTENCES={}", self.tts_max_sentences),
            format!("TTS_MAX_CHARS={}", self.tts_max_chars),
            format!("TTS_VOLUME={}", (self.tts_volume * 100.0).round() as u8),
            format!("AUDIO_DUCK_ENABLED={}", self.audio_duck_enabled),
            format!("AUDIO_DUCK_LEVEL={}", self.audio_duck_level),
            format!("SUPERTONIC_VOICE={}", self.supertonic_voice),
            format!("SUPERTONIC_PYTHON={}", self.supertonic_python.display()),
            format!("BARGE_IN={}", self.barge_in),
            format!("BARGE_IN_MIN_RMS={}", self.barge_in_min_rms),
            format!("AEC_ENABLED={}", self.aec_enabled),
            format!("VOICE_BARGE_MODE={}", self.voice_barge_mode.as_str()),
            format!("BARGE_WARMUP_MS={}", self.barge_warmup_ms),
            format!("REALTIME_BARGE_IN={}", self.realtime_barge_in),
            format!("BARGE_SPEECH_TRIGGER_MS={}", self.barge_speech_trigger_ms),
            format!("CONTINUOUS_CHAT={}", self.continuous_chat),
            format!("WAKE_WORDS={}", self.wake_words.join(",")),
            format!("WAKE_MIN_RMS={}", self.wake_min_rms),
            format!("WAKE_SILENCE_MS={}", self.wake_silence_ms),
            format!("WAKE_TIMEOUT_SECS={}", self.wake_timeout_secs),
            format!("WAKE_MAX_SEGMENT_SECS={}", self.wake_max_segment_secs),
            format!("WAKE_VAD_MODE={}", self.wake_vad_mode),
            format!("JARVIS_DEBUG={}", self.debug),
            format!("WAKE_DEBUG={}", self.wake_debug),
            format!("ADB_BIN={}", self.adb_bin),
            secret_line("ADB_SERIAL", self.adb_serial.as_deref()),
            secret_line("LLM_API_KEY", Some(self.api_key.as_str())),
            secret_line("VISION_API_KEY", Some(self.vision_api_key.as_str())),
            secret_line("TAVILY_API_KEY", tavily),
            secret_line("BRIGHTDATA_API_KEY", brightdata),
        ]
    }
}

fn option_or_unset(value: Option<&str>) -> &str {
    value
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("<unset>")
}

fn secret_line(key: &str, value: Option<&str>) -> String {
    format!("{key}={}", mask_secret(value))
}

fn mask_secret(value: Option<&str>) -> &'static str {
    match value {
        Some(value) if !value.trim().is_empty() => "<set>",
        _ => "<unset>",
    }
}

/// LLM_API_KEY wins when the variable is present (even when empty, for local
/// endpoints); otherwise fall back to the legacy OPENCODE_API_KEY.
fn pick_api_key(llm_key: Option<&str>, opencode_key: Option<&str>) -> String {
    match llm_key {
        Some(value) => value.trim().to_string(),
        None => opencode_key.unwrap_or_default().trim().to_string(),
    }
}

fn pick_string(primary: Option<&str>, fallback: Option<&str>, default: &str) -> String {
    primary
        .filter(|value| !value.trim().is_empty())
        .or_else(|| fallback.filter(|value| !value.trim().is_empty()))
        .map(|value| value.trim().to_string())
        .unwrap_or_else(|| default.trim().to_string())
}

/// Accept both OpenCode's prefixed endpoint and standard OpenAI-compatible
/// bases used by OpenAI, DeepSeek, OpenRouter, Ollama and LM Studio.
fn build_chat_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else if base.to_ascii_lowercase().contains("opencode") {
        format!("{base}/openai/v1/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

/// Resolve a runtime file without depending on the build directory.
///
/// Lookup order:
/// 1. current working directory;
/// 2. the executable's directory;
/// 3. the repository root when the executable lives in `target\debug` or
///    `target\release`;
/// 4. the compile-time manifest directory, as a development-only fallback.
pub fn resolve_runtime_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    resolve_with_bases(
        path,
        &cwd,
        exe_dir.as_deref(),
        option_env!("CARGO_MANIFEST_DIR").map(Path::new),
    )
}

fn candidates_for(
    path: &Path,
    cwd: &Path,
    exe_dir: Option<&Path>,
    manifest: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    push_unique(&mut candidates, cwd.join(path));
    if let Some(exe_dir) = exe_dir {
        push_unique(&mut candidates, exe_dir.join(path));
        if is_cargo_profile(exe_dir)
            && let Some(root) = exe_dir.parent().and_then(Path::parent)
        {
            push_unique(&mut candidates, root.join(path));
        }
    }
    if let Some(manifest) = manifest {
        push_unique(&mut candidates, manifest.join(path));
    }
    candidates
}

fn resolve_with_bases(
    path: &Path,
    cwd: &Path,
    exe_dir: Option<&Path>,
    manifest: Option<&Path>,
) -> PathBuf {
    let candidates = candidates_for(path, cwd, exe_dir, manifest);
    candidates
        .iter()
        .find(|candidate| candidate.exists())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

fn push_unique(candidates: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidates.contains(&candidate) {
        candidates.push(candidate);
    }
}

fn is_cargo_profile(dir: &Path) -> bool {
    matches!(
        dir.file_name().and_then(|name| name.to_str()),
        Some("debug" | "release")
    )
}

fn env_path(key: &str, default: &str) -> PathBuf {
    let value = std::env::var(key).unwrap_or_else(|_| default.to_string());
    resolve_runtime_path(value)
}

fn bool_from(raw: Option<&str>, default: bool) -> bool {
    raw.map(|value| {
        matches!(
            value.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on" | "да"
        )
    })
    .unwrap_or(default)
}

/// `JARVIS_DEBUG` is the primary debug flag. When `JARVIS_DEBUG` is unset,
/// `WAKE_DEBUG=1` remains a backwards-compatible alias that enables wake debug logs.
fn parse_debug_flags(jarvis_debug: Option<&str>, wake_debug: Option<&str>) -> (bool, bool) {
    let debug = bool_from(jarvis_debug, false);
    let wake_debug = match jarvis_debug.map(str::trim).filter(|s| !s.is_empty()) {
        Some(_) => debug,
        None => bool_from(wake_debug, false),
    };
    (debug, wake_debug)
}

fn env_bool(key: &str, default: bool) -> bool {
    bool_from(std::env::var(key).ok().as_deref(), default)
}

/// Current local time formatted as `HH:MM:SS.mmm` so runtime diagnostics and
/// `[perf]` lines are aligned in time.
pub fn log_timestamp() -> String {
    chrono::Local::now().format("%H:%M:%S%.3f").to_string()
}

/// True when `JARVIS_DEBUG=1` is active in the published configuration.
pub fn debug_enabled() -> bool {
    ACTIVE
        .get()
        .map(|cfg| cfg.debug)
        .unwrap_or_else(|| env_bool("JARVIS_DEBUG", false))
}

fn env_f32(key: &str, default: f32) -> f32 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

fn env_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

pub(crate) fn clamp_duck_level(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.25
    }
}

fn duck_level_from(raw: Option<&str>) -> f32 {
    raw.and_then(|value| value.trim().parse::<f32>().ok())
        .map(clamp_duck_level)
        .unwrap_or(0.25)
}

fn wake_silence_ms_from(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(450)
        .clamp(200, 2_000)
}

fn barge_in_min_rms_from(raw: Option<&str>) -> f32 {
    raw.and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.001, 0.1))
        .unwrap_or(0.09)
}

fn barge_speech_trigger_ms_from(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(160)
        .clamp(80, 600)
}

fn barge_warmup_ms_from(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(300)
        .clamp(0, 2_000)
}

fn tts_volume_from(raw: Option<&str>) -> f32 {
    raw.and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(100.0)
        .clamp(0.0, 100.0)
        / 100.0
}

fn wake_max_segment_secs_from(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .min(600)
}

fn wake_vad_mode_from(raw: Option<&str>) -> String {
    match raw.unwrap_or("aggressive").trim().to_lowercase().as_str() {
        "quality" => "quality".to_string(),
        "low_bitrate" | "low-bitrate" => "low_bitrate".to_string(),
        "very_aggressive" | "very-aggressive" => "very_aggressive".to_string(),
        _ => "aggressive".to_string(),
    }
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);

        let dir = std::env::temp_dir().join(format!(
            "jarvis-config-test-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn path_candidates_follow_runtime_fallback_order() {
        let cwd = Path::new("work");
        let exe_dir = Path::new("repo").join("target").join("release");
        let manifest = Path::new("build").join("manifest");

        let candidates = candidates_for(
            Path::new("apps.json"),
            cwd,
            Some(exe_dir.as_path()),
            Some(manifest.as_path()),
        );

        assert_eq!(
            candidates,
            vec![
                cwd.join("apps.json"),
                exe_dir.join("apps.json"),
                Path::new("repo").join("apps.json"),
                manifest.join("apps.json"),
            ]
        );
    }

    #[test]
    fn repo_root_is_only_added_for_cargo_profile_dirs() {
        let exe_dir = Path::new("repo").join("bin");
        let candidates = candidates_for(
            Path::new("apps.json"),
            Path::new("work"),
            Some(exe_dir.as_path()),
            None,
        );

        assert_eq!(
            candidates,
            vec![
                Path::new("work").join("apps.json"),
                exe_dir.join("apps.json"),
            ]
        );
    }

    #[test]
    fn existing_candidate_wins_in_lookup_order() {
        let root = test_dir("lookup");
        let cwd = root.join("work");
        let exe_dir = root.join("repo").join("target").join("release");
        let repo_root = root.join("repo");
        let manifest = root.join("manifest");
        for dir in [&cwd, &exe_dir, &repo_root, &manifest] {
            fs::create_dir_all(dir).unwrap();
        }

        let relative = Path::new("apps.json");
        let resolve = || {
            resolve_with_bases(
                relative,
                &cwd,
                Some(exe_dir.as_path()),
                Some(manifest.as_path()),
            )
        };

        // Nothing exists yet: the working directory candidate is used.
        assert_eq!(resolve(), cwd.join(relative));

        // Executable directory is next.
        fs::write(exe_dir.join(relative), "{}").unwrap();
        assert_eq!(resolve(), exe_dir.join(relative));

        // Working directory wins over the executable directory.
        fs::write(cwd.join(relative), "{}").unwrap();
        assert_eq!(resolve(), cwd.join(relative));

        // For target\release builds the repo root wins over the manifest dir.
        fs::remove_file(cwd.join(relative)).unwrap();
        fs::remove_file(exe_dir.join(relative)).unwrap();
        fs::write(repo_root.join(relative), "{}").unwrap();
        assert_eq!(resolve(), repo_root.join(relative));

        // The compile-time manifest dir is the last resort.
        fs::remove_file(repo_root.join(relative)).unwrap();
        fs::write(manifest.join(relative), "{}").unwrap();
        assert_eq!(resolve(), manifest.join(relative));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn absolute_paths_are_not_rewritten() {
        let path = std::env::temp_dir().join("jarvis-absolute-apps.json");
        assert_eq!(resolve_runtime_path(path.clone()), path);
    }

    #[test]
    fn secret_masking_never_prints_values() {
        assert_eq!(mask_secret(Some("sk-live-secret")), "<set>");
        assert_eq!(mask_secret(Some("")), "<unset>");
        assert_eq!(mask_secret(Some("   ")), "<unset>");
        assert_eq!(mask_secret(None), "<unset>");

        let line = secret_line("LLM_API_KEY", Some("sk-live-secret"));
        assert_eq!(line, "LLM_API_KEY=<set>");
        assert!(!line.contains("sk-live-secret"));

        assert_eq!(
            secret_line("BRIGHTDATA_API_KEY", None),
            "BRIGHTDATA_API_KEY=<unset>"
        );
        assert_eq!(
            secret_line("TAVILY_API_KEY", None),
            "TAVILY_API_KEY=<unset>"
        );
    }

    #[test]
    fn config_report_includes_non_secret_diagnostics() {
        let cfg = Config::from_env().unwrap();
        let report = cfg.config_report();
        for key in [
            "LLM_URL=",
            "JARVIS_INPUT_DEVICE=",
            "JARVIS_TOOL_ROOT=",
            "JARVIS_APPS=",
            "SOUNDVOLUMEVIEW_BIN=",
            "AUDIO_DEVICE_HEADPHONES=",
            "AUDIO_DEVICE_SPEAKERS=",
        ] {
            assert!(
                report.iter().any(|line| line.starts_with(key)),
                "missing {key} in --config"
            );
        }
        assert!(report.iter().all(|line| !line.contains("sk-live-secret")));
    }

    #[cfg(windows)]
    #[test]
    fn config_report_reflects_app_stored_search_key() {
        let mut cfg = Config::from_env().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "jarvis-config-secrets-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        cfg.db_path = dir.join("jarvis.db");
        cfg.tavily_api_key = None;

        crate::secrets::set(
            &cfg.db_path,
            crate::secrets::TAVILY_API_KEY,
            Some("tvly-test-key"),
        )
        .unwrap();
        let report = cfg.config_report();
        assert!(
            report.iter().any(|line| line == "TAVILY_API_KEY=<set>"),
            "stored key must be reported as set"
        );

        crate::secrets::set(&cfg.db_path, crate::secrets::TAVILY_API_KEY, None).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn llm_api_key_falls_back_only_when_unset() {
        assert_eq!(pick_api_key(Some("llm-key"), Some("old-key")), "llm-key");
        assert_eq!(
            pick_api_key(None, Some(" old-key ")),
            "old-key",
            "legacy OPENCODE_API_KEY is trimmed"
        );
        assert_eq!(
            pick_api_key(Some(""), Some("old-key")),
            "",
            "explicit empty LLM_API_KEY disables auth for local endpoints"
        );
        assert_eq!(pick_api_key(None, None), "");
    }

    #[test]
    fn chat_url_supports_cloud_and_local_bases() {
        assert_eq!(
            build_chat_url("https://opencode.ai/inference/go"),
            "https://opencode.ai/inference/go/openai/v1/chat/completions"
        );
        assert_eq!(
            build_chat_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            build_chat_url("https://openrouter.ai/api/v1/"),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            build_chat_url("http://localhost:11434"),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            build_chat_url("http://localhost:1234/v1"),
            "http://localhost:1234/v1/chat/completions"
        );
    }

    #[test]
    fn duck_level_defaults_and_clamps() {
        assert_eq!(duck_level_from(None), 0.25);
        assert_eq!(duck_level_from(Some("0.4")), 0.4);
        assert_eq!(duck_level_from(Some("bad")), 0.25);
        assert_eq!(duck_level_from(Some("5")), 1.0);
        assert_eq!(duck_level_from(Some("-1")), 0.0);
        assert_eq!(clamp_duck_level(f32::NAN), 0.25);
    }

    #[test]
    fn wake_silence_defaults_to_450_and_clamps() {
        assert_eq!(wake_silence_ms_from(None), 450);
        assert_eq!(wake_silence_ms_from(Some("450")), 450);
        assert_eq!(wake_silence_ms_from(Some("bad")), 450);
        assert_eq!(wake_silence_ms_from(Some("100")), 200);
        assert_eq!(wake_silence_ms_from(Some("5000")), 2_000);
    }

    #[test]
    fn barge_min_rms_defaults_and_clamps() {
        assert_eq!(barge_in_min_rms_from(None), 0.09);
        assert_eq!(barge_in_min_rms_from(Some("0.02")), 0.02);
        assert_eq!(barge_in_min_rms_from(Some("bad")), 0.09);
        assert_eq!(barge_in_min_rms_from(Some("0.0001")), 0.001);
        assert_eq!(barge_in_min_rms_from(Some("5")), 0.1);
        assert_eq!(barge_in_min_rms_from(Some("NaN")), 0.09);
    }

    #[test]
    fn barge_speech_trigger_defaults_and_clamps() {
        assert_eq!(barge_speech_trigger_ms_from(None), 160);
        assert_eq!(barge_speech_trigger_ms_from(Some("200")), 200);
        assert_eq!(barge_speech_trigger_ms_from(Some("bad")), 160);
        assert_eq!(barge_speech_trigger_ms_from(Some("10")), 80);
        assert_eq!(barge_speech_trigger_ms_from(Some("9999")), 600);
    }

    #[test]
    fn voice_barge_mode_defaults_to_classic_and_honors_legacy_flag() {
        assert_eq!(BargeMode::from_env(None, None), BargeMode::Classic);
        assert_eq!(
            BargeMode::from_env(Some("classic"), Some("1")),
            BargeMode::Classic
        );
        assert_eq!(
            BargeMode::from_env(Some(" LIVE "), Some("false")),
            BargeMode::Live
        );
        assert_eq!(BargeMode::from_env(None, Some("true")), BargeMode::Live);
        assert_eq!(BargeMode::from_env(None, Some("1")), BargeMode::Live);
        assert_eq!(BargeMode::from_env(None, Some("false")), BargeMode::Classic);
        assert_eq!(
            BargeMode::from_env(Some("nonsense"), Some("true")),
            BargeMode::Classic
        );
        assert_eq!(BargeMode::Live.as_str(), "live");
        assert_eq!(BargeMode::Classic.as_str(), "classic");
    }

    #[test]
    fn barge_warmup_defaults_and_clamps() {
        assert_eq!(barge_warmup_ms_from(None), 300);
        assert_eq!(barge_warmup_ms_from(Some("450")), 450);
        assert_eq!(barge_warmup_ms_from(Some("0")), 0);
        assert_eq!(barge_warmup_ms_from(Some("bad")), 300);
        assert_eq!(barge_warmup_ms_from(Some("9999")), 2_000);
    }

    #[test]
    fn tts_volume_defaults_and_clamps() {
        assert!((tts_volume_from(None) - 1.0).abs() < f32::EPSILON);
        assert!((tts_volume_from(Some("50")) - 0.5).abs() < f32::EPSILON);
        assert_eq!(tts_volume_from(Some("0")), 0.0);
        assert!((tts_volume_from(Some("150")) - 1.0).abs() < f32::EPSILON);
        assert!((tts_volume_from(Some("bad")) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn wake_segment_and_vad_settings_parse() {
        assert_eq!(wake_max_segment_secs_from(None), 0);
        assert_eq!(wake_max_segment_secs_from(Some("0")), 0);
        assert_eq!(wake_max_segment_secs_from(Some("120")), 120);
        assert_eq!(wake_max_segment_secs_from(Some("9999")), 600);
        assert_eq!(wake_vad_mode_from(None), "aggressive");
        assert_eq!(wake_vad_mode_from(Some("quality")), "quality");
        assert_eq!(wake_vad_mode_from(Some("low-bitrate")), "low_bitrate");
        assert_eq!(
            wake_vad_mode_from(Some("very_aggressive")),
            "very_aggressive"
        );
        assert_eq!(wake_vad_mode_from(Some("nonsense")), "aggressive");
    }

    #[test]
    fn vision_settings_fall_back_and_mask_key() {
        assert_eq!(
            pick_string(Some("https://vision"), Some("https://llm"), "base"),
            "https://vision"
        );
        assert_eq!(
            pick_string(Some("   "), Some("https://llm"), "base"),
            "https://llm"
        );
        assert_eq!(pick_string(None, None, "base"), "base");
        assert_eq!(
            pick_string(Some("vision-model"), Some("llm-model"), ""),
            "vision-model"
        );
        assert_eq!(pick_string(None, Some("llm-model"), ""), "llm-model");

        let line = secret_line("VISION_API_KEY", Some("vision-secret"));
        assert_eq!(line, "VISION_API_KEY=<set>");
        assert!(!line.contains("vision-secret"));
    }

    #[test]
    fn jarvis_debug_parses_and_supports_wake_debug_alias() {
        assert_eq!(parse_debug_flags(None, None), (false, false));
        assert_eq!(parse_debug_flags(Some("0"), None), (false, false));
        assert_eq!(parse_debug_flags(Some("false"), Some("1")), (false, false));
        assert_eq!(parse_debug_flags(Some("1"), None), (true, true));
        assert_eq!(parse_debug_flags(Some("true"), Some("0")), (true, true));
        assert_eq!(parse_debug_flags(Some("yes"), None), (true, true));
        assert_eq!(parse_debug_flags(Some("on"), None), (true, true));
        assert_eq!(parse_debug_flags(Some("да"), None), (true, true));
        // Backwards-compatible alias when JARVIS_DEBUG is unset.
        assert_eq!(parse_debug_flags(None, Some("1")), (false, true));
        assert_eq!(parse_debug_flags(Some("   "), Some("true")), (false, true));
    }

    #[test]
    fn log_timestamp_has_millisecond_precision() {
        let stamp = log_timestamp();
        assert_eq!(stamp.len(), 12, "expected HH:MM:SS.mmm, got {stamp}");
        let bytes = stamp.as_bytes();
        assert_eq!(bytes[2], b':');
        assert_eq!(bytes[5], b':');
        assert_eq!(bytes[8], b'.');
    }
}
